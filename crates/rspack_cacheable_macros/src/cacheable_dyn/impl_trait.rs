use proc_macro::TokenStream;
use quote::quote;
use syn::{GenericParam, Ident, ItemTrait, parse_quote};

use super::DynArgs;

/// For trait definition: `pub trait Iterator { ... }`
pub fn impl_trait(mut input: ItemTrait, args: DynArgs) -> TokenStream {
  let crate_path = &args.crate_path;
  let trait_ident = &input.ident;
  let trait_vis = &input.vis;
  let generic_params = input.generics.params.iter().map(|p| {
    // remove default value
    let mut p = p.clone();
    if let GenericParam::Type(param) = &mut p {
      param.eq_token = None;
      param.default = None;
    }
    quote! { #p }
  });
  let generic_params = quote! { #(#generic_params),* };
  let deserialize_trait_ident =
    Ident::new(&format!("Deserialize{trait_ident}"), trait_ident.span());
  let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
  let mut static_generics = input.generics.clone();
  let static_predicates: Vec<syn::WherePredicate> = input
    .generics
    .params
    .iter()
    .filter_map(|p| match p {
      GenericParam::Type(ty) => {
        let ident = &ty.ident;
        Some(parse_quote! { #ident: 'static })
      }
      GenericParam::Lifetime(lt) => {
        let lifetime = &lt.lifetime;
        Some(parse_quote! { #lifetime: 'static })
      }
      GenericParam::Const(_) => None,
    })
    .collect();
  if !static_predicates.is_empty() {
    static_generics
      .make_where_clause()
      .predicates
      .extend(static_predicates);
  }
  let (_, _, static_where_clause) = static_generics.split_for_impl();

  input
    .supertraits
    .push(parse_quote! { #crate_path::r#dyn::SerializeDyn });

  input.items.push(parse_quote! {
      #[doc(hidden)]
      fn __dyn_id(&self) -> u64;
  });

  quote! {
      #input

        const _: () = {
            use std::alloc::{Layout, LayoutError};

            use #crate_path::__private::rkyv::{
                bytecheck::CheckBytes,
                ptr_meta,
                traits::{ArchivePointee, LayoutRaw},
                ArchiveUnsized, ArchivedMetadata, DeserializeUnsized, Portable, SerializeUnsized,
            };
            use #crate_path::{
                r#dyn::{
                    validation::check_bytes_dyn, ArchivedDynMetadata, DeserializeDyn,
                    MismatchedDyn, UnregisteredDyn,
                },
                Error, Deserializer, Serializer, Validator,
            };

            unsafe impl #impl_generics ptr_meta::Pointee for dyn #trait_ident #ty_generics #where_clause {
                type Metadata = ptr_meta::DynMetadata<Self>;
            }

            impl #impl_generics ArchiveUnsized for dyn #trait_ident #ty_generics #static_where_clause {
                type Archived = dyn #deserialize_trait_ident #ty_generics;

                fn archived_metadata(&self) -> ArchivedMetadata<Self> {
                    ArchivedDynMetadata::new(#trait_ident::__dyn_id(self))
                }
            }

            impl #impl_generics LayoutRaw for dyn #trait_ident #ty_generics #where_clause {
                fn layout_raw(
                    metadata: <Self as ptr_meta::Pointee>::Metadata,
                ) -> Result<Layout, LayoutError> {
                    Ok(metadata.layout())
                }
            }

            impl #impl_generics SerializeUnsized<Serializer<'_>> for dyn #trait_ident #ty_generics #static_where_clause {
                fn serialize_unsized(
                    &self,
                    serializer: &mut Serializer
                ) -> Result<usize, Error> {
                    self.serialize_dyn(serializer)
                }
            }

            #trait_vis trait #deserialize_trait_ident #impl_generics: DeserializeDyn<dyn #trait_ident #ty_generics> + Portable #where_clause {}
            unsafe impl #impl_generics ptr_meta::Pointee for dyn #deserialize_trait_ident #ty_generics #where_clause {
                type Metadata = ptr_meta::DynMetadata<Self>;
            }

            impl<__T: DeserializeDyn<dyn #trait_ident #ty_generics> + Portable, #generic_params> #deserialize_trait_ident #ty_generics for __T #where_clause {}

            impl #impl_generics ArchivePointee for dyn #deserialize_trait_ident #ty_generics #static_where_clause {
                type ArchivedMetadata = ArchivedDynMetadata<Self>;

                #[inline]
                fn pointer_metadata(
                    archived: &Self::ArchivedMetadata,
                ) -> <Self as ptr_meta::Pointee>::Metadata {
                    archived.lookup_metadata_or(
                        ptr_meta::metadata(core::ptr::null::<UnregisteredDyn>() as *const Self),
                        ptr_meta::metadata(core::ptr::null::<MismatchedDyn>() as *const Self),
                    )
                }
            }


            impl #impl_generics DeserializeUnsized<dyn #trait_ident #ty_generics, Deserializer> for dyn #deserialize_trait_ident #ty_generics #static_where_clause {
                unsafe fn deserialize_unsized(
                    &self,
                    deserializer: &mut Deserializer,
                    out: *mut dyn #trait_ident #ty_generics
                ) -> Result<(), Error> {
                    self.deserialize_dyn(deserializer, out)
                }

                fn deserialize_metadata(&self) -> <dyn #trait_ident #ty_generics as ptr_meta::Pointee>::Metadata {
                    self.deserialized_pointer_metadata()
                }
            }

            impl #impl_generics LayoutRaw for dyn #deserialize_trait_ident #ty_generics #where_clause {
                fn layout_raw(
                    metadata: <Self as ptr_meta::Pointee>::Metadata,
                ) -> Result<Layout, LayoutError> {
                    Ok(metadata.layout())
                }
            }

            // CheckBytes
            unsafe impl #impl_generics CheckBytes<Validator<'_>> for dyn #deserialize_trait_ident #ty_generics #static_where_clause {
                #[inline]
                unsafe fn check_bytes(
                    value: *const Self,
                    context: &mut Validator,
                ) -> Result<(), Error> {
                    unsafe {
                        check_bytes_dyn(
                            value,
                            context,
                            ptr_meta::metadata(core::ptr::null::<UnregisteredDyn>() as *const Self),
                            ptr_meta::metadata(core::ptr::null::<MismatchedDyn>() as *const Self),
                        )
                    }
                }
            }
        };
  }
  .into()
}
