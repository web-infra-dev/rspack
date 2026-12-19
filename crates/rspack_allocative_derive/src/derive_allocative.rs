/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under both the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree and the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree.
 */

use proc_macro2::{Ident, Span};
use quote::{ToTokens, quote_spanned};
use syn::{
  Attribute, Data, DataEnum, DataStruct, DeriveInput, Field, Fields, FieldsNamed, FieldsUnnamed,
  GenericParam, Generics, LitStr, Path, Token, Variant, parse::ParseStream, spanned::Spanned,
};

const fn hash(s: &str) -> u64 {
  let mut hash = 0xcbf2_9ce4_8422_2325;
  let mut i = 0;
  while i < s.len() {
    let b = s.as_bytes()[i];
    hash ^= b as u64;
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    i += 1;
  }
  hash
}

pub(crate) fn derive_allocative(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
  match derive_allocative_impl(input.into()) {
    Ok(tokens) => tokens.into(),
    Err(err) => err.to_compile_error().into(),
  }
}

fn impl_generics(
  generics: &Generics,
  attrs: &AllocativeAttrs,
) -> syn::Result<proc_macro2::TokenStream> {
  if let Some(bound) = &attrs.bound
    && !bound.is_empty()
  {
    let span = attrs.span.unwrap_or_else(Span::call_site);
    let bound = bound.parse::<proc_macro2::TokenStream>()?;
    return Ok(quote_spanned! { span => < #bound > });
  }

  let mut impl_generics = Vec::new();
  for p in &generics.params {
    impl_generics.push(match p {
      GenericParam::Type(tp) => {
        let mut tp = tp.clone();
        tp.default = None;
        tp.to_token_stream()
      }
      GenericParam::Lifetime(l) => l.to_token_stream(),
      GenericParam::Const(c) => {
        let mut c = c.clone();
        c.default = None;
        c.to_token_stream()
      }
    });
  }
  if impl_generics.is_empty() {
    Ok(quote_spanned! { generics.span() => })
  } else {
    Ok(quote_spanned! { generics.span() => <#(#impl_generics),*> })
  }
}

fn derive_allocative_impl(
  input: proc_macro2::TokenStream,
) -> syn::Result<proc_macro2::TokenStream> {
  let input: DeriveInput = syn::parse2(input)?;
  let name = &input.ident;
  let (_impl_generics, type_generics, _) = input.generics.split_for_impl();

  let attrs = extract_attrs(&input.attrs)?;
  let reflected_enum = uses_enum_reflection(&input, &attrs)?;
  let impl_generics = impl_generics(&input.generics, &attrs)?;
  // Bind the visitor with a single hygiene context. The struct and enum tokens may come
  // from a macro expansion, so quoting `visitor` with a field or variant span would create
  // a different identifier that cannot resolve to the parameter.
  let visitor = Ident::new("visitor", Span::call_site());
  let mut generics = input.generics.clone();
  if reflected_enum {
    generics
      .make_where_clause()
      .predicates
      .push(syn::parse_quote!(Self: 'static));
  } else if !input.generics.params.is_empty() && !attrs.skip && attrs.bound.is_none() {
    let bounds = typed_field_bounds(&input.data)?;
    if !bounds.is_empty() {
      generics.make_where_clause().predicates.extend(bounds);
    }
  }
  let where_clause = &generics.where_clause;

  let body = if attrs.skip {
    quote_spanned! { input.span() =>
    }
  } else if reflected_enum {
    let Data::Enum(data) = &input.data else {
      unreachable!()
    };
    gen_reflected_enum(data, &visitor)
  } else {
    gen_visit_body(&input, &visitor)?
  };

  let generated = quote_spanned! {input.span()=>
      impl #impl_generics rspack_allocative::Allocative for #name #type_generics #where_clause {
          #[allow(unused, warnings)]
          fn visit<'allocative_a, 'allocative_b: 'allocative_a>(
              &self,
              #visitor: &'allocative_a mut rspack_allocative::Visitor<'allocative_b>,
          ) {
              let mut #visitor = #visitor.enter_self::<Self>(self);
              #body
              #visitor.exit();
          }
      }
  };
  if let Some(path) = attrs.crate_path {
    let mut implementation: syn::ItemImpl = syn::parse2(generated)?;
    syn::visit_mut::VisitMut::visit_item_impl_mut(&mut CratePath(path), &mut implementation);
    Ok(implementation.into_token_stream())
  } else {
    Ok(generated)
  }
}

fn typed_field_bounds(data: &Data) -> syn::Result<Vec<syn::WherePredicate>> {
  let mut bounds = Vec::new();
  let mut add_fields = |fields: &Fields| -> syn::Result<()> {
    for field in fields {
      let attrs = extract_attrs(&field.attrs)?;
      if !attrs.skip && attrs.visit.is_none() {
        let ty = &field.ty;
        bounds.push(syn::parse_quote_spanned! { field.span() => #ty: rspack_allocative::Visit });
      }
    }
    Ok(())
  };
  match data {
    Data::Struct(data) => add_fields(&data.fields)?,
    Data::Enum(data) => {
      for variant in &data.variants {
        if !extract_attrs(&variant.attrs)?.skip {
          add_fields(&variant.fields)?;
        }
      }
    }
    Data::Union(_) => {}
  }
  Ok(bounds)
}

struct CratePath(Path);

impl syn::visit_mut::VisitMut for CratePath {
  fn visit_path_mut(&mut self, path: &mut Path) {
    if path
      .segments
      .first()
      .is_some_and(|segment| segment.ident == "rspack_allocative")
    {
      let tail = path.segments.iter().skip(1).cloned().collect::<Vec<_>>();
      *path = self.0.clone();
      path.segments.extend(tail);
    }
    syn::visit_mut::visit_path_mut(self, path);
  }
}

fn uses_enum_reflection(input: &DeriveInput, attrs: &AllocativeAttrs) -> syn::Result<bool> {
  if attrs.skip || attrs.bound.is_some() || input.generics.lifetimes().next().is_some() {
    return Ok(false);
  }
  let Data::Enum(data) = &input.data else {
    return Ok(false);
  };
  // Preserve typed traversal for the pinned compiler's unevaluated-array limitation.
  if input.generics.const_params().next().is_some() {
    return Ok(false);
  }
  for variant in &data.variants {
    let attrs = extract_attrs(&variant.attrs)?;
    if attrs.skip || attrs.visit.is_some() {
      return Ok(false);
    }
    for field in &variant.fields {
      let attrs = extract_attrs(&field.attrs)?;
      if attrs.skip || attrs.visit.is_some() {
        return Ok(false);
      }
      let mut arrays = NonliteralArrays(false);
      syn::visit::Visit::visit_type(&mut arrays, &field.ty);
      if arrays.0 {
        return Ok(false);
      }
    }
  }
  Ok(true)
}

struct NonliteralArrays(bool);

impl<'ast> syn::visit::Visit<'ast> for NonliteralArrays {
  fn visit_type_array(&mut self, array: &'ast syn::TypeArray) {
    self.0 |= !matches!(array.len, syn::Expr::Lit(_));
    syn::visit::visit_type_array(self, array);
  }
}

fn gen_reflected_enum(input: &DataEnum, visitor: &Ident) -> proc_macro2::TokenStream {
  if input.variants.is_empty() {
    return quote_spanned! { input.variants.span() => };
  }
  let cases = input.variants.iter().enumerate().map(|(index, variant)| {
    let name = &variant.ident;
    let pattern = match variant.fields {
      Fields::Unit => return quote_spanned! { variant.span() => Self::#name => {}, },
      Fields::Named(_) => quote_spanned! { variant.span() => Self::#name { .. } },
      Fields::Unnamed(_) => quote_spanned! { variant.span() => Self::#name(..) },
    };
    quote_spanned! { variant.span() =>
        #pattern => {
            // SAFETY: This match arm proves the active variant's declaration-order index.
            unsafe {
                rspack_allocative::__macro_refs::visit_enum_variant::<Self, #index>(self, &mut #visitor);
            }
        },
    }
  });
  quote_spanned! { input.variants.span() => match self { #(#cases)* } }
}

fn gen_visit_body(input: &DeriveInput, visitor: &Ident) -> syn::Result<proc_macro2::TokenStream> {
  match &input.data {
    Data::Struct(s) => gen_visit_struct(s, visitor),
    Data::Union(_) => Err(syn::Error::new_spanned(input, "unions are not supported")),
    Data::Enum(e) => gen_visit_enum(e, visitor),
  }
}

fn gen_visit_enum(input: &DataEnum, visitor: &Ident) -> syn::Result<proc_macro2::TokenStream> {
  let cases = input
    .variants
    .iter()
    .map(|variant| gen_visit_enum_variant(variant, visitor))
    .collect::<syn::Result<proc_macro2::TokenStream>>()?;
  if cases.is_empty() {
    // Rust does not understand
    // ```
    // match self {
    // }
    // ```
    // for enums with no variants where `self` is `&Self`.
    Ok(quote_spanned! {input.variants.span()=>
    })
  } else {
    Ok(quote_spanned! {input.variants.span()=>
    match self {
            #cases
        }
    })
  }
}

fn allocative_key(s: &str) -> proc_macro2::TokenStream {
  // Compile hash at proc macro time, otherwise it will have to be computed by MIRI.
  let hash = hash(s);
  quote_spanned! {proc_macro2::Span::call_site()=>
      rspack_allocative::Key::new_unchecked(#hash, #s)
  }
}

fn gen_visit_enum_variant(
  input: &Variant,
  visitor: &Ident,
) -> syn::Result<proc_macro2::TokenStream> {
  let name = &input.ident;
  let name_str = name.to_string();

  let variant_attrs = extract_attrs(&input.attrs)?;

  let variant_key = allocative_key(&name_str);

  // TODO: enter variant.
  match &input.fields {
    Fields::Unit => Ok(quote_spanned! {input.span()=>
        Self::#name => {},
    }),
    Fields::Unnamed(unnamed) => {
      let field_names = fields_unnamed_names(unnamed)?;
      let visit_fields = unnamed
        .unnamed
        .iter()
        .enumerate()
        .zip(field_names.iter())
        .map(|((i, f), n)| {
          if variant_attrs.skip {
            Ok(quote_spanned! {f.span()=>
            })
          } else {
            gen_visit_field(&i.to_string(), n, f, visitor)
          }
        })
        .collect::<syn::Result<proc_macro2::TokenStream>>()?;
      Ok(quote_spanned! {input.span()=>
          Self::#name(#(#field_names),*) => {
              let mut #visitor = #visitor.enter(#variant_key, std::mem::size_of::<Self>());
              #visit_fields
              #visitor.exit();
          },
      })
    }
    Fields::Named(named) => {
      let field_names = fields_named_names(named)?;
      let visit_fields = field_names
        .iter()
        .zip(named.named.iter())
        .map(|(ident, f)| {
          if variant_attrs.skip {
            Ok(quote_spanned! {f.span()=>
            })
          } else {
            gen_visit_field(&ident.to_string(), ident, f, visitor)
          }
        })
        .collect::<syn::Result<proc_macro2::TokenStream>>()?;
      Ok(quote_spanned! {input.span()=>
          Self::#name { #(#field_names),* } => {
              let mut #visitor = #visitor.enter(#variant_key, std::mem::size_of::<Self>());
              #visit_fields
              #visitor.exit();
          },
      })
    }
  }
}

fn fields_named_names(fields: &FieldsNamed) -> syn::Result<Vec<&Ident>> {
  fields
    .named
    .iter()
    .map(|f| {
      f.ident
        .as_ref()
        .ok_or_else(|| syn::Error::new_spanned(f, "unnamed field in named"))
    })
    .collect()
}

fn fields_unnamed_names(fields: &FieldsUnnamed) -> syn::Result<Vec<Ident>> {
  fields
    .unnamed
    .iter()
    .enumerate()
    .map(|(i, f)| Ok(Ident::new(&format!("f{i}"), f.span())))
    .collect()
}

fn gen_visit_struct(input: &DataStruct, visitor: &Ident) -> syn::Result<proc_macro2::TokenStream> {
  match &input.fields {
    Fields::Named(named) => {
      let names = fields_named_names(named)?;
      let visit_fields = names
        .iter()
        .zip(named.named.iter())
        .map(|(ident, f)| gen_visit_field(&ident.to_string(), ident, f, visitor))
        .collect::<syn::Result<proc_macro2::TokenStream>>()?;
      Ok(quote_spanned! {input.fields.span()=>
          let Self { #(#names),* } = self;
          #visit_fields
      })
    }
    Fields::Unnamed(unnamed) => {
      let names = fields_unnamed_names(unnamed)?;
      let visit_fields = names
        .iter()
        .enumerate()
        .zip(unnamed.unnamed.iter())
        .map(|((i, ident), field)| gen_visit_field(&i.to_string(), ident, field, visitor))
        .collect::<syn::Result<proc_macro2::TokenStream>>()?;
      Ok(quote_spanned! {input.fields.span()=>
          let Self(#(#names),*) = self;
          #visit_fields
      })
    }
    Fields::Unit => Ok(quote_spanned! {input.fields.span()=>}),
  }
}

fn gen_visit_field(
  label: &str,
  ident: &Ident,
  field: &Field,
  visitor: &Ident,
) -> syn::Result<proc_macro2::TokenStream> {
  let attrs = extract_attrs(&field.attrs)?;
  let field_key = allocative_key(label);
  if attrs.skip {
    Ok(quote_spanned! {field.span()=>})
  } else if let Some(visit) = attrs.visit {
    let ty = &field.ty;
    Ok(quote_spanned! {field.span()=>
        // TODO(nga): figure out how to put this snippet in a member function of the visitor.
        {
            let mut #visitor = #visitor.enter(#field_key, std::mem::size_of::<#ty>());
            #visit(#ident, &mut #visitor);
            #visitor.exit();
        }
    })
  } else {
    // Specify type parameter explicitly to prevent implicit conversion.
    let ty = &field.ty;
    Ok(quote_spanned! {ident.span()=>
        #visitor.visit_field::<#ty>(#field_key, #ident);
    })
  }
}

#[derive(Default)]
struct AllocativeAttrs {
  span: Option<Span>,
  skip: bool,
  bound: Option<String>,
  visit: Option<Path>,
  crate_path: Option<Path>,
}

/// Parse an `#[allocative(...)]` annotation.
fn extract_attrs(attrs: &[Attribute]) -> syn::Result<AllocativeAttrs> {
  syn::custom_keyword!(skip);
  syn::custom_keyword!(bound);
  syn::custom_keyword!(visit);
  syn::custom_keyword!(crate_path);

  let mut opts = AllocativeAttrs::default();

  for attr in attrs.iter() {
    if !attr.path().is_ident("allocative") {
      continue;
    }

    opts.span = Some(attr.span());

    attr.parse_args_with(|input: ParseStream| {
      loop {
        if input.parse::<skip>().is_ok() {
          if opts.skip {
            return Err(input.error("`skip` was set twice"));
          }
          opts.skip = true;
        } else if input.parse::<bound>().is_ok() {
          input.parse::<Token![=]>()?;
          let bound = input.parse::<LitStr>()?;
          if opts.bound.is_some() {
            return Err(input.error("`bound` was set twice"));
          }
          opts.bound = Some(bound.value());
        } else if input.parse::<crate_path>().is_ok() {
          input.parse::<Token![=]>()?;
          let value = input.parse::<LitStr>()?;
          if opts.crate_path.is_some() {
            return Err(input.error("`crate_path` was set twice"));
          }
          opts.crate_path = Some(value.parse()?);
        } else if input.parse::<visit>().is_ok() {
          input.parse::<Token![=]>()?;
          let visit = input.parse::<Path>()?;
          if opts.visit.is_some() {
            return Err(input.error("`visit` was set twice"));
          }
          opts.visit = Some(visit);
        }

        if input.is_empty() {
          return Ok(());
        }

        input.parse::<Token![,]>()?;
      }
    })?;
  }

  Ok(opts)
}
