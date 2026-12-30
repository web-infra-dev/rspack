use proc_macro2::TokenStream;
use quote::quote;
use syn::{ItemStruct, Result, ext::IdentExt};

pub fn expand(input: ItemStruct) -> Result<TokenStream> {
  let ident = &input.ident;
  let name = ident.unraw().to_string();
  let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
  let mut fields = Vec::new();
  for field in &input.fields {
    let Some(key) = &field.ident else {
      return Err(syn::Error::new_spanned(field, "expected a named field"));
    };
    let label = key.unraw().to_string();
    let value = if let Some(attr) = field
      .attrs
      .iter()
      .find(|a| a.path().is_ident("debug_field"))
    {
      let value = attr.parse_args::<syn::Expr>()?;
      quote! { &(#value) }
    } else {
      quote! { &self.#key }
    };
    fields.push(quote! { .field(#label, #value) });
  }
  Ok(quote! {
    impl #impl_generics ::std::fmt::Debug for #ident #ty_generics #where_clause {
      fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
        f.debug_struct(#name) #(#fields)* .finish()
      }
    }
  })
}
