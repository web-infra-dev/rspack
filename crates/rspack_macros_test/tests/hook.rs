use rspack_error::Result;
use rspack_hook::{define_hook, plugin, plugin_hook};

mod simple {
  use super::*;

  define_hook!(Render: SeriesBail(compilation: &Compilation, source: &mut Source) -> bool);

  struct Compilation {
    id: u32,
    render_hook: RenderHook,
  }

  struct Source {
    content: String,
  }

  #[plugin]
  #[derive(Default)]
  struct MyRenderPlugin;

  #[plugin_hook(Render for MyRenderPlugin)]
  async fn render(&self, compilation: &Compilation, source: &mut Source) -> Result<Option<bool>> {
    source.content += "plugin.render";
    source.content += &compilation.id.to_string();
    Ok(Some(true))
  }

  #[tokio::test]
  async fn test() -> Result<()> {
    let mut compilation = Compilation {
      id: 0,
      render_hook: RenderHook::default(),
    };
    let mut source = Source {
      content: String::new(),
    };
    let plugin = MyRenderPlugin::default();
    compilation.render_hook.tap(render::new(&plugin));
    let result = compilation
      .render_hook
      .call(&compilation, &mut source)
      .await?;
    assert_eq!(result, Some(true));
    assert_eq!(source.content, "plugin.render0");
    Ok(())
  }
}

mod sync_series {
  use super::*;

  define_hook!(Render: Sync(compilation: &Compilation, source: &mut Source));

  struct Compilation {
    id: u32,
    render_hook: RenderHook,
  }

  struct Source {
    content: String,
  }

  #[plugin]
  #[derive(Default)]
  struct MyRenderPlugin;

  #[plugin_hook(Render for MyRenderPlugin)]
  fn render(&self, compilation: &Compilation, source: &mut Source) -> Result<()> {
    source.content += "plugin.render";
    source.content += &compilation.id.to_string();
    Ok(())
  }

  #[test]
  fn test() -> Result<()> {
    let mut compilation = Compilation {
      id: 1,
      render_hook: RenderHook::default(),
    };
    let mut source = Source {
      content: String::new(),
    };
    let plugin = MyRenderPlugin::default();
    compilation.render_hook.tap(render::new(&plugin));
    compilation.render_hook.call(&compilation, &mut source)?;
    assert_eq!(source.content, "plugin.render1");
    Ok(())
  }
}

mod stage_order {
  use rspack_hook::Hook as _;

  use super::*;

  define_hook!(Render: Sync(source: &mut String), intercept = true);

  struct Tap {
    label: &'static str,
    stage: i32,
  }

  impl Render for Tap {
    fn run(&self, source: &mut String) -> Result<()> {
      source.push_str(self.label);
      Ok(())
    }

    fn stage(&self) -> i32 {
      self.stage
    }
  }

  struct AdditionalTaps;

  impl rspack_hook::Interceptor<RenderHook> for AdditionalTaps {
    fn call_blocking(
      &self,
      _hook: &RenderHook,
    ) -> Result<Vec<<RenderHook as rspack_hook::Hook>::Tap>> {
      Ok(vec![
        Box::new(Tap {
          label: "D",
          stage: 5,
        }),
        Box::new(Tap {
          label: "E",
          stage: 10,
        }),
      ])
    }
  }

  #[test]
  fn sorts_base_taps_at_registration() -> Result<()> {
    let mut hook = RenderHook::default();
    hook.tap(Tap {
      label: "A",
      stage: 10,
    });
    hook.tap(Tap {
      label: "B",
      stage: 0,
    });
    hook.tap(Tap {
      label: "C",
      stage: 10,
    });

    let mut source = String::new();
    hook.call(&mut source)?;
    assert_eq!(source, "BAC");
    Ok(())
  }

  #[test]
  fn sorts_additional_taps_by_stage_indices() -> Result<()> {
    let mut hook = RenderHook::default();
    hook.tap(Tap {
      label: "A",
      stage: 10,
    });
    hook.tap(Tap {
      label: "B",
      stage: 0,
    });
    hook.tap(Tap {
      label: "C",
      stage: 10,
    });
    hook.intercept(AdditionalTaps);

    let mut source = String::new();
    hook.call(&mut source)?;
    assert_eq!(source, "BDACE");
    Ok(())
  }
}

mod no_intercept {
  use super::*;

  define_hook!(AsyncRun: Series(log: &mut String));
  define_hook!(SyncRun: Sync(log: &mut String), intercept = false);

  #[plugin]
  #[derive(Default)]
  struct TestPlugin {
    tag: &'static str,
  }

  #[plugin_hook(AsyncRun for TestPlugin, stage = 5)]
  async fn on_async_default_tracing(&self, log: &mut String) -> Result<()> {
    log.push_str(self.tag);
    Ok(())
  }

  #[plugin_hook(AsyncRun for TestPlugin, stage = -5, tracing = false)]
  async fn on_async_no_tracing(&self, log: &mut String) -> Result<()> {
    log.push_str(self.tag);
    Ok(())
  }

  #[plugin_hook(SyncRun for TestPlugin, stage = 1)]
  fn on_sync(&self, log: &mut String) -> Result<()> {
    log.push_str(self.tag);
    Ok(())
  }

  #[tokio::test]
  async fn async_no_intercept_orders_stages_and_tracing_variants() -> Result<()> {
    let mut hook = AsyncRunHook::default();
    assert!(hook.is_empty());

    let p1 = TestPlugin::new_inner("B");
    let p2 = TestPlugin::new_inner("A");
    hook.tap(on_async_default_tracing::new(&p1));
    hook.tap(on_async_no_tracing::new(&p2));

    assert!(!hook.is_empty());
    assert_eq!(hook.tap_stages(), &[-5, 5]);

    let mut log = String::new();
    hook.call(&mut log).await?;
    assert_eq!(log, "AB");
    Ok(())
  }

  #[test]
  fn sync_no_intercept_works() -> Result<()> {
    let mut hook = SyncRunHook::default();
    assert!(hook.is_empty());

    let p1 = TestPlugin::new_inner("S2");
    let p2 = TestPlugin::new_inner("S1");
    hook.tap(on_sync::new(&p1));
    hook.tap(on_sync::new(&p2));

    assert!(!hook.is_empty());
    assert_eq!(hook.tap_stages(), &[1, 1]);

    let mut log = String::new();
    hook.call(&mut log)?;
    assert_eq!(log, "S2S1");
    Ok(())
  }
}

mod async_interceptors {
  use rspack_hook::Hook as _;

  use super::*;

  define_hook!(SeriesStep: Series(log: &mut String), intercept = true);
  define_hook!(BailStep: SeriesBail(log: &mut String) -> String, intercept = true);
  define_hook!(WaterfallStep: SeriesWaterfall(data: String) -> String, intercept = true);

  struct SeriesTap(&'static str, i32);
  #[async_trait::async_trait]
  impl SeriesStep for SeriesTap {
    async fn run(&self, log: &mut String) -> Result<()> {
      log.push_str(self.0);
      Ok(())
    }

    fn stage(&self) -> i32 {
      self.1
    }
  }

  struct SeriesExtra;
  #[async_trait::async_trait]
  impl rspack_hook::Interceptor<SeriesStepHook> for SeriesExtra {
    async fn call(
      &self,
      _hook: &SeriesStepHook,
    ) -> Result<Vec<<SeriesStepHook as rspack_hook::Hook>::Tap>> {
      Ok(vec![
        Box::new(SeriesTap("I2", 10)),
        Box::new(SeriesTap("I1", 0)),
      ])
    }
  }

  struct BailTap(&'static str, i32, Option<&'static str>);
  #[async_trait::async_trait]
  impl BailStep for BailTap {
    async fn run(&self, log: &mut String) -> Result<Option<String>> {
      log.push_str(self.0);
      Ok(self.2.map(str::to_string))
    }

    fn stage(&self) -> i32 {
      self.1
    }
  }

  struct BailExtra;
  #[async_trait::async_trait]
  impl rspack_hook::Interceptor<BailStepHook> for BailExtra {
    async fn call(
      &self,
      _hook: &BailStepHook,
    ) -> Result<Vec<<BailStepHook as rspack_hook::Hook>::Tap>> {
      Ok(vec![
        Box::new(BailTap("I_HIT", 5, Some("from_interceptor"))),
        Box::new(BailTap("I_SKIP", 20, Some("unreachable"))),
      ])
    }
  }

  struct WaterfallTap(&'static str, i32);
  #[async_trait::async_trait]
  impl WaterfallStep for WaterfallTap {
    async fn run(&self, mut data: String) -> Result<String> {
      data.push_str(self.0);
      Ok(data)
    }

    fn stage(&self) -> i32 {
      self.1
    }
  }

  struct WaterfallExtra;
  #[async_trait::async_trait]
  impl rspack_hook::Interceptor<WaterfallStepHook> for WaterfallExtra {
    async fn call(
      &self,
      _hook: &WaterfallStepHook,
    ) -> Result<Vec<<WaterfallStepHook as rspack_hook::Hook>::Tap>> {
      Ok(vec![Box::new(WaterfallTap("->I", 5))])
    }
  }

  #[tokio::test]
  async fn series_bail_and_waterfall_interceptors() -> Result<()> {
    let mut series = SeriesStepHook::default();
    series.tap(SeriesTap("T1", 0));
    series.tap(SeriesTap("T2", 10));
    series.intercept(SeriesExtra);
    let mut log = String::new();
    series.call(&mut log).await?;
    assert_eq!(log, "T1I1T2I2");

    let mut bail = BailStepHook::default();
    bail.tap(BailTap("T1", 0, None));
    bail.tap(BailTap("T2", 10, Some("from_tap")));
    bail.intercept(BailExtra);
    let mut log = String::new();
    let res = bail.call(&mut log).await?;
    assert_eq!(res.as_deref(), Some("from_interceptor"));
    assert_eq!(log, "T1I_HIT");

    let mut waterfall = WaterfallStepHook::default();
    waterfall.tap(WaterfallTap("->T1", 0));
    waterfall.tap(WaterfallTap("->T2", 10));
    waterfall.intercept(WaterfallExtra);
    let res = waterfall.call("start".to_string()).await?;
    assert_eq!(res, "start->T1->I->T2");
    Ok(())
  }
}

mod sync_bail {
  use rspack_hook::Hook as _;

  use super::*;

  define_hook!(Step: SyncBail(log: &mut String) -> bool, intercept = true);

  struct Tap(char, i32, Option<bool>);

  impl Step for Tap {
    fn run(&self, log: &mut String) -> Result<Option<bool>> {
      log.push(self.0);
      Ok(self.2)
    }

    fn stage(&self) -> i32 {
      self.1
    }
  }

  struct Extra;

  impl rspack_hook::Interceptor<StepHook> for Extra {
    fn call_blocking(&self, _hook: &StepHook) -> Result<Vec<<StepHook as rspack_hook::Hook>::Tap>> {
      Ok(vec![Box::new(Tap('B', 5, Some(false)))])
    }
  }

  #[test]
  fn stops_at_first_some_with_and_without_interceptors() -> Result<()> {
    let mut hook = StepHook::default();
    hook.tap(Tap('A', 0, None));
    hook.tap(Tap('C', 10, Some(true)));
    hook.tap(Tap('D', 20, None));

    let mut log = String::new();
    assert_eq!(hook.call(&mut log)?, Some(true));
    assert_eq!(log, "AC");

    log.clear();
    hook.intercept(Extra);
    assert_eq!(hook.call(&mut log)?, Some(false));
    assert_eq!(log, "AB");
    Ok(())
  }
}
