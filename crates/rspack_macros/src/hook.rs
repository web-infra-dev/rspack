use proc_macro2::TokenStream;
use quote::quote;
use syn::{
  Error, Ident, Lifetime, LitStr, PatType, Result, Token, TypePath,
  parse::{Parse, ParseStream},
  punctuated::Punctuated,
  token::Comma,
  visit_mut::VisitMut,
};

struct InferredLifetimeReplacer {
  lifetime: Lifetime,
  replaced: bool,
}

impl VisitMut for InferredLifetimeReplacer {
  fn visit_lifetime_mut(&mut self, lifetime: &mut Lifetime) {
    if lifetime.ident == "_" {
      *lifetime = self.lifetime.clone();
      self.replaced = true;
    }
  }
}

pub struct DefineHookInput {
  trait_name: Ident,
  args: Punctuated<PatType, Comma>,
  exec_kind: ExecKind,
  tracing: Option<syn::LitBool>,
  intercept: Option<syn::LitBool>,
}

impl Parse for DefineHookInput {
  fn parse(input: ParseStream) -> Result<Self> {
    let trait_name = Ident::parse(input)?;
    <Token![:]>::parse(input)?;
    let kind_ident = Ident::parse(input)?;
    let kind = kind_ident.to_string();
    let content;
    syn::parenthesized!(content in input);
    let args = content.parse_terminated(PatType::parse, Token![,])?;
    let exec_kind = match kind.as_str() {
      "SeriesBail" => ExecKind::SeriesBail {
        ret: ExecKind::parse_ret(input)?,
      },
      "SyncBail" => ExecKind::SyncBail {
        ret: ExecKind::parse_ret(input)?,
      },
      "SeriesWaterfall" => {
        let ret = match ExecKind::parse_ret(input)? {
          Some(t) => t,
          None => {
            return Err(Error::new(
              input.span(),
              "Waterfall hooks must explicitly define a return type",
            ));
          }
        };
        ExecKind::SeriesWaterfall { ret }
      }
      "Series" => ExecKind::Series,
      "Sync" => ExecKind::Sync,
      "Parallel" => ExecKind::Parallel,
      _ => {
        return Err(Error::new_spanned(
          kind_ident,
          "unsupported hook execution kind",
        ));
      }
    };

    let mut tracing = None;
    let mut intercept = None;
    while input.peek(Token![,]) {
      input.parse::<Token![,]>()?;
      let ident = input.parse::<syn::Ident>()?;
      input.parse::<Token![=]>()?;

      match ident.to_string().as_str() {
        "tracing" => {
          tracing = Some(input.parse()?);
        }
        "intercept" => {
          intercept = Some(input.parse()?);
        }
        _ => return Err(input.error("expected \"tracing\" or \"intercept\" or end of attribute")),
      }
    }

    Ok(Self {
      trait_name,
      args,
      exec_kind,
      tracing,
      intercept,
    })
  }
}

impl DefineHookInput {
  pub fn expand(self) -> Result<TokenStream> {
    let DefineHookInput {
      trait_name,
      mut args,
      mut exec_kind,
      tracing,
      intercept,
    } = self;
    let mut lifetime_replacer = InferredLifetimeReplacer {
      lifetime: Lifetime::new("'__rspack_hook", trait_name.span()),
      replaced: false,
    };
    for arg in args.iter_mut() {
      lifetime_replacer.visit_pat_type_mut(arg);
    }
    exec_kind.replace_inferred_lifetimes(&mut lifetime_replacer);
    let method_generics = if lifetime_replacer.replaced {
      let lifetime = &lifetime_replacer.lifetime;
      quote! { <#lifetime> }
    } else {
      TokenStream::new()
    };

    let is_async = exec_kind.is_async();
    let intercept_enabled = intercept.is_some_and(|bool_lit| bool_lit.value);
    let ret = exec_kind.return_type();
    let attr = is_async.then(|| quote! { #[::rspack_hook::__macro_helper::async_trait] });
    let run_sig = quote! { fn run #method_generics (&self, #args) -> #ret; };
    let run_sig = if is_async {
      quote! { async #run_sig }
    } else {
      run_sig
    };
    let arg_names = args
      .iter()
      .map(|arg| match &*arg.pat {
        syn::Pat::Ident(pat) => Ok(&pat.ident),
        _ => Err(Error::new_spanned(arg, "unexpected arg")),
      })
      .collect::<Result<Punctuated<&Ident, Comma>>>()?;
    let hook_name = Ident::new(&format!("{trait_name}Hook"), trait_name.span());
    let hook_name_lit_str = LitStr::new(&hook_name.to_string(), trait_name.span());
    let fast_body = exec_kind.fast_body(&arg_names);
    let call_body = if intercept_enabled {
      let slow_call = if is_async {
        quote! { self.call_with_interceptors(#arg_names).await }
      } else {
        quote! { self.call_with_interceptors(#arg_names) }
      };
      quote! {
        if self.common.interceptor_count() != 0 {
          #slow_call
        } else {
          #fast_body
        }
      }
    } else {
      fast_body
    };
    let call_body = if tracing.is_none_or(|bool_lit| bool_lit.value) {
      let tracing_span_name = LitStr::new(&format!("hook:{trait_name}"), trait_name.span());
      if is_async {
        quote! {
          let __rspack_tracing_span =
            ::rspack_hook::__macro_helper::tracing::info_span!(#tracing_span_name);
          ::rspack_hook::__macro_helper::tracing::Instrument::instrument(
            async { #call_body },
            __rspack_tracing_span,
          )
          .await
        }
      } else {
        quote! {
          let tracing_span = ::rspack_hook::__macro_helper::tracing::info_span!(#tracing_span_name);
          let _tracing_span_guard = tracing_span.enter();
          #call_body
        }
      }
    } else {
      call_body
    };
    let call_fn = if is_async {
      quote! {
        async fn call #method_generics (&self, #args) -> #ret {
          #call_body
        }
      }
    } else {
      quote! {
        fn call #method_generics (&self, #args) -> #ret {
          #call_body
        }
      }
    };
    let call_with_interceptors_fn = intercept_enabled.then(|| {
      let slow_body = exec_kind.slow_body(&arg_names);
      if is_async {
        quote! {
          #[inline(never)]
          #[allow(clippy::too_many_arguments)]
          async fn call_with_interceptors #method_generics (&self, #args) -> #ret {
            #slow_body
          }
        }
      } else {
        quote! {
          #[inline(never)]
          #[allow(clippy::too_many_arguments)]
          fn call_with_interceptors #method_generics (&self, #args) -> #ret {
            #slow_body
          }
        }
      }
    });
    let interceptors_field = intercept_enabled.then(|| {
      quote! { interceptors: Vec<Box<dyn ::rspack_hook::Interceptor<Self> + Send + Sync>>, }
    });
    let interceptors_default = intercept_enabled.then(|| {
      quote! { interceptors: Default::default(), }
    });
    let hook_trait_impl = intercept_enabled.then(|| {
      quote! {
        impl ::rspack_hook::Hook for #hook_name {
          type Tap = Box<dyn #trait_name + Send + Sync>;

          fn used_stages(&self) -> Vec<i32> {
            self.common.used_stages()
          }

          #[inline]
          fn intercept(&mut self, interceptor: impl ::rspack_hook::Interceptor<Self> + Send + Sync + 'static) {
            self.intercept_boxed(Box::new(interceptor));
          }
        }
      }
    });
    let intercept_boxed_fn = intercept_enabled.then(|| {
      quote! {
        #[inline(never)]
        fn intercept_boxed(
          &mut self,
          interceptor: Box<dyn ::rspack_hook::Interceptor<Self> + Send + Sync>,
        ) {
          self.common.increment_interceptor_count();
          self.interceptors.push(interceptor);
        }
      }
    });
    Ok(quote! {
      #attr
      pub trait #trait_name {
        #run_sig
        fn stage(&self) -> i32 {
          0
        }
      }

      pub struct #hook_name {
        common: ::rspack_hook::HookCommon,
        taps: Vec<Box<dyn #trait_name + Send + Sync>>,
        #interceptors_field
      }

      #hook_trait_impl

      impl std::fmt::Debug for #hook_name {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
          f.write_str(self.common.name())
        }
      }

      impl Default for #hook_name {
        fn default() -> Self {
          Self {
            common: ::rspack_hook::HookCommon::new(#hook_name_lit_str),
            taps: Default::default(),
            #interceptors_default
          }
        }
      }

      impl #hook_name {
        pub #call_fn

        #call_with_interceptors_fn

        pub fn tap_stages(&self) -> &[i32] {
          self.common.tap_stages()
        }

        #[inline]
        pub fn tap(&mut self, tap: impl #trait_name + Send + Sync + 'static) {
          self.tap_boxed(Box::new(tap));
        }

        #[inline(never)]
        fn tap_boxed(&mut self, tap: Box<dyn #trait_name + Send + Sync>) {
          let index = self.common.register_tap(tap.stage());
          self.taps.insert(index, tap);
        }

        #intercept_boxed_fn

        pub fn is_empty(&self) -> bool {
          self.common.is_empty()
        }
      }
    })
  }
}

enum ExecKind {
  Series,
  Sync,
  SyncBail { ret: Option<TypePath> },
  SeriesBail { ret: Option<TypePath> },
  SeriesWaterfall { ret: TypePath },
  Parallel,
}

impl ExecKind {
  fn is_async(&self) -> bool {
    !matches!(self, Self::Sync | Self::SyncBail { .. })
  }

  pub fn parse_ret(input: ParseStream) -> Result<Option<TypePath>> {
    Ok(if input.peek(Token![->]) {
      <Token![->]>::parse(input)?;
      let ret = TypePath::parse(input)?;
      Some(ret)
    } else {
      None
    })
  }

  pub fn return_type(&self) -> TokenStream {
    match self {
      Self::SeriesBail { ret } | Self::SyncBail { ret } => {
        if let Some(ret) = ret {
          quote! { ::rspack_hook::__macro_helper::Result<std::option::Option<#ret>> }
        } else {
          quote! { ::rspack_hook::__macro_helper::Result<std::option::Option<()>> }
        }
      }
      Self::SeriesWaterfall { ret } => {
        quote! { ::rspack_hook::__macro_helper::Result<#ret> }
      }
      _ => quote! { ::rspack_hook::__macro_helper::Result<()> },
    }
  }

  fn replace_inferred_lifetimes(&mut self, replacer: &mut InferredLifetimeReplacer) {
    match self {
      Self::SeriesBail { ret: Some(ret) }
      | Self::SyncBail { ret: Some(ret) }
      | Self::SeriesWaterfall { ret } => {
        replacer.visit_type_path_mut(ret);
      }
      _ => {}
    }
  }

  fn additional_taps(&self) -> TokenStream {
    let call = if self.is_async() {
      quote! { additional_taps.extend(interceptor.call(self).await?); }
    } else {
      quote! { additional_taps.extend(interceptor.call_blocking(self)?); }
    };
    quote! {
      let mut additional_taps = std::vec::Vec::new();
      for interceptor in self.interceptors.iter() {
        #call
      }
      let additional_stages: std::vec::Vec<_> = additional_taps.iter().map(|tap| tap.stage()).collect();
    }
  }

  fn waterfall_args<'a>(args: &'a Punctuated<&'a Ident, Comma>) -> (&'a Ident, Vec<TokenStream>) {
    let args = args.iter().copied().collect::<Vec<_>>();
    let data_arg = args
      .iter()
      .copied()
      .find(|arg| *arg == "data")
      .or_else(|| args.first().copied())
      .expect("waterfall hooks must have at least one argument");
    let tap_args = args
      .iter()
      .map(|arg| {
        if arg == &data_arg {
          quote! { data }
        } else {
          quote! { #arg }
        }
      })
      .collect::<Vec<_>>();
    (data_arg, tap_args)
  }

  pub fn fast_body(&self, args: &Punctuated<&Ident, Comma>) -> TokenStream {
    match self {
      Self::Series => {
        quote! {
          for tap in &self.taps {
            tap.run(#args).await?;
          }
          Ok(())
        }
      }
      Self::Sync => {
        quote! {
          for tap in &self.taps {
            tap.run(#args)?;
          }
          Ok(())
        }
      }
      Self::SeriesBail { .. } => {
        quote! {
          for tap in &self.taps {
            if let Some(res) = tap.run(#args).await? {
              return Ok(Some(res));
            }
          }
          Ok(None)
        }
      }
      Self::SeriesWaterfall { .. } => {
        let (data_arg, tap_args) = Self::waterfall_args(args);
        quote! {
          let mut data = #data_arg;
          for tap in &self.taps {
            data = tap.run(#(#tap_args),*).await?;
          }
          Ok(data)
        }
      }
      Self::Parallel => {
        quote! {
          let futs: std::vec::Vec<_> = self.taps.iter().map(|t| t.run(#args)).collect();
          futures_concurrency::vec::TryJoin(futs).await?;
          Ok(())
        }
      }
    }
  }

  pub fn slow_body(&self, args: &Punctuated<&Ident, Comma>) -> TokenStream {
    let additional_taps = self.additional_taps();
    let pick_tap = quote! {
      let tap = if index.is_tap() {
        &*self.taps[index.index()]
      } else {
        &*additional_taps[index.index()]
      };
    };
    match self {
      Self::Series => {
        quote! {
          #additional_taps
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            #pick_tap
            tap.run(#args).await?;
          }
          Ok(())
        }
      }
      Self::Sync => {
        quote! {
          #additional_taps
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            #pick_tap
            tap.run(#args)?;
          }
          Ok(())
        }
      }
      Self::SyncBail { .. } => {
        quote! {
          if self.common.interceptor_count() == 0 {
            for tap in &self.taps {
              if let Some(res) = tap.run(#args)? {
                return Ok(Some(res));
              }
            }
            return Ok(None);
          }

          #additional_taps
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            if index.is_tap() {
              if let Some(res) = self.taps[index.index()].run(#args)? {
                return Ok(Some(res));
              }
            } else if let Some(res) = additional_taps[index.index()].run(#args)? {
              return Ok(Some(res));
            }
          }
          Ok(None)
        }
      }
      Self::SeriesBail { .. } => {
        quote! {
          #additional_taps
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            #pick_tap
            if let Some(res) = tap.run(#args).await? {
              return Ok(Some(res));
            }
          }
          Ok(None)
        }
      }
      Self::SeriesWaterfall { .. } => {
        let (data_arg, tap_args) = Self::waterfall_args(args);
        quote! {
          let mut data = #data_arg;
          #additional_taps
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            #pick_tap
            data = tap.run(#(#tap_args),*).await?;
          }
          Ok(data)
        }
      }
      Self::Parallel => {
        quote! {
          #additional_taps
          let mut futs = std::vec::Vec::with_capacity(self.taps.len() + additional_taps.len());
          for index in ::rspack_hook::merged_tap_indices_by_stage(self.common.tap_stages(), &additional_stages) {
            #pick_tap
            futs.push(tap.run(#args));
          }
          futures_concurrency::vec::TryJoin(futs).await?;
          Ok(())
        }
      }
    }
  }
}
