use rspack_cacheable::{
  enable_cacheable as cacheable, enable_cacheable_dyn as cacheable_dyn,
  rkyv::{
    niche::niching::Null,
    with::{Niche, NicheInto},
  },
};

#[cacheable_dyn]
trait TraitA {
  fn read_a(&self) -> u64;
}

#[cacheable_dyn]
trait TraitB {
  fn read_b(&self) -> u64;
}

#[cacheable_dyn]
trait GenericTrait<T>: Send + Sync {
  fn get(&self) -> T;
}

#[cacheable]
struct ImplA {
  value: u64,
}

#[cacheable_dyn]
impl TraitA for ImplA {
  fn read_a(&self) -> u64 {
    self.value
  }
}

#[cacheable]
struct ImplB {
  value: u64,
}

#[cacheable_dyn]
impl TraitB for ImplB {
  fn read_b(&self) -> u64 {
    self.value
  }
}

#[cacheable]
struct DualImpl {
  value: u64,
}

#[cacheable_dyn]
impl TraitA for DualImpl {
  fn read_a(&self) -> u64 {
    self.value + 1
  }
}

#[cacheable_dyn]
impl TraitB for DualImpl {
  fn read_b(&self) -> u64 {
    self.value + 2
  }
}

#[cacheable]
struct GenericU32 {
  value: u32,
}

#[cacheable_dyn]
impl GenericTrait<u32> for GenericU32 {
  fn get(&self) -> u32 {
    self.value
  }
}

#[cacheable]
struct GenericString {
  value: String,
}

#[cacheable_dyn]
impl GenericTrait<String> for GenericString {
  fn get(&self) -> String {
    self.value.clone()
  }
}

#[cacheable]
struct NichedOptionBox {
  #[cacheable(with = Niche)]
  item: Option<Box<dyn TraitA>>,
}

#[cacheable]
struct NicheIntoNullBox {
  #[cacheable(with = NicheInto<Null>)]
  item: Option<Box<dyn TraitA>>,
}

#[forbid(unsafe_code)]
mod safe_tests {
  use std::sync::{Arc, Weak};

  use rspack_cacheable::{r#dyn::ArchivedDynMetadata, from_bytes, rkyv::ArchiveUnsized, to_bytes};

  use super::{
    DualImpl, GenericString, GenericTrait, GenericU32, ImplA, ImplB, NicheIntoNullBox,
    NichedOptionBox, TraitA, TraitB,
  };

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_cross_trait_deserialization_rejected() {
    let b: Box<dyn TraitB> = Box::new(ImplB { value: 42 });
    let bytes = to_bytes(&b, &()).unwrap();

    let err = from_bytes::<Box<dyn TraitA>, ()>(&bytes, &())
      .err()
      .expect("cross-trait deserialization should fail");
    assert!(
      err.to_string().contains("mismatched trait object type"),
      "unexpected error: {err}"
    );

    let ok = from_bytes::<Box<dyn TraitB>, ()>(&bytes, &()).unwrap();
    assert_eq!(ok.read_b(), 42);
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_same_struct_two_traits_deserialization() {
    let as_a: Box<dyn TraitA> = Box::new(DualImpl { value: 10 });
    let bytes_a = to_bytes(&as_a, &()).unwrap();

    let err_b = from_bytes::<Box<dyn TraitB>, ()>(&bytes_a, &())
      .err()
      .expect("deserializing TraitA bytes as TraitB should fail");
    assert!(
      err_b.to_string().contains("mismatched trait object type"),
      "unexpected error: {err_b}"
    );
    assert_eq!(
      from_bytes::<Box<dyn TraitA>, ()>(&bytes_a, &())
        .unwrap()
        .read_a(),
      11
    );

    let as_b: Box<dyn TraitB> = Box::new(DualImpl { value: 20 });
    let bytes_b = to_bytes(&as_b, &()).unwrap();

    let err_a = from_bytes::<Box<dyn TraitA>, ()>(&bytes_b, &())
      .err()
      .expect("deserializing TraitB bytes as TraitA should fail");
    assert!(
      err_a.to_string().contains("mismatched trait object type"),
      "unexpected error: {err_a}"
    );
    assert_eq!(
      from_bytes::<Box<dyn TraitB>, ()>(&bytes_b, &())
        .unwrap()
        .read_b(),
      22
    );
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_unregistered_dyn_id_returns_err() {
    let a: Box<dyn TraitA> = Box::new(ImplA { value: 7 });
    let bytes = to_bytes(&a, &()).unwrap();
    let dyn_id_bytes = a.__dyn_id().to_le_bytes();
    let offset = bytes
      .windows(dyn_id_bytes.len())
      .rposition(|window| window == dyn_id_bytes)
      .expect("serialized bytes should contain dyn_id");

    let mut corrupted = bytes.clone();
    corrupted[offset] ^= 0xff;
    let err = from_bytes::<Box<dyn TraitA>, ()>(&corrupted, &())
      .err()
      .expect("corrupted dyn_id should fail");
    assert!(
      err.to_string().contains("unregistered impl"),
      "unexpected error: {err}"
    );

    let mut zeroed = bytes;
    zeroed[offset..offset + 8].fill(0);
    let err = from_bytes::<Box<dyn TraitA>, ()>(&zeroed, &())
      .err()
      .expect("zeroed dyn_id should fail");
    assert!(
      err.to_string().contains("unregistered impl"),
      "unexpected error: {err}"
    );
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_generic_trait_mismatched_type_args_rejected() {
    let g_u32: Box<dyn GenericTrait<u32>> = Box::new(GenericU32 { value: 99 });
    let bytes_u32 = to_bytes(&g_u32, &()).unwrap();

    let err = from_bytes::<Box<dyn GenericTrait<String>>, ()>(&bytes_u32, &())
      .err()
      .expect("mismatched generic trait arg should fail");
    assert!(
      err.to_string().contains("mismatched trait object type"),
      "unexpected error: {err}"
    );
    assert_eq!(
      from_bytes::<Box<dyn GenericTrait<u32>>, ()>(&bytes_u32, &())
        .unwrap()
        .get(),
      99
    );

    let g_str: Box<dyn GenericTrait<String>> = Box::new(GenericString {
      value: String::from("hello"),
    });
    let bytes_str = to_bytes(&g_str, &()).unwrap();

    let err = from_bytes::<Box<dyn GenericTrait<u32>>, ()>(&bytes_str, &())
      .err()
      .expect("mismatched generic trait arg should fail");
    assert!(
      err.to_string().contains("mismatched trait object type"),
      "unexpected error: {err}"
    );
    assert_eq!(
      from_bytes::<Box<dyn GenericTrait<String>>, ()>(&bytes_str, &())
        .unwrap()
        .get(),
      "hello"
    );
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_niched_option_box_roundtrip_and_corruption() {
    let none = NichedOptionBox { item: None };
    let bytes = to_bytes(&none, &()).unwrap();
    let roundtripped = from_bytes::<NichedOptionBox, ()>(&bytes, &()).unwrap();
    assert!(roundtripped.item.is_none());

    let some = NichedOptionBox {
      item: Some(Box::new(ImplA { value: 42 })),
    };
    let dyn_id_bytes = some.item.as_deref().unwrap().__dyn_id().to_le_bytes();
    let bytes = to_bytes(&some, &()).unwrap();
    let roundtripped = from_bytes::<NichedOptionBox, ()>(&bytes, &()).unwrap();
    assert_eq!(roundtripped.item.as_deref().unwrap().read_a(), 42);

    let offset = bytes
      .windows(dyn_id_bytes.len())
      .rposition(|window| window == dyn_id_bytes)
      .expect("serialized bytes should contain dyn_id");

    let mut zeroed = bytes.clone();
    zeroed[offset..offset + 8].fill(0);
    let err = from_bytes::<NichedOptionBox, ()>(&zeroed, &())
      .err()
      .expect("corrupted Some with zeroed dyn_id should fail");
    assert!(
      err.to_string().contains("unregistered impl"),
      "unexpected error: {err}"
    );

    let b = ImplB { value: 1 };
    let mut swapped = bytes;
    swapped[offset..offset + 8].copy_from_slice(&TraitB::__dyn_id(&b).to_le_bytes());
    let err = from_bytes::<NichedOptionBox, ()>(&swapped, &())
      .err()
      .expect("corrupted Some with mismatched trait dyn_id should fail");
    assert!(
      err.to_string().contains("mismatched trait object type"),
      "unexpected error: {err}"
    );

    let null_none = NicheIntoNullBox { item: None };
    let bytes = to_bytes(&null_none, &()).unwrap();
    assert!(
      from_bytes::<NicheIntoNullBox, ()>(&bytes, &())
        .unwrap()
        .item
        .is_none()
    );

    let null_some = NicheIntoNullBox {
      item: Some(Box::new(ImplA { value: 77 })),
    };
    let bytes = to_bytes(&null_some, &()).unwrap();
    assert_eq!(
      from_bytes::<NicheIntoNullBox, ()>(&bytes, &())
        .unwrap()
        .item
        .as_deref()
        .unwrap()
        .read_a(),
      77
    );
    let offset = bytes
      .windows(dyn_id_bytes.len())
      .rposition(|window| window == dyn_id_bytes)
      .expect("serialized bytes should contain dyn_id");
    let mut zeroed_null = bytes;
    zeroed_null[offset..offset + 8].fill(0);
    let err = from_bytes::<NicheIntoNullBox, ()>(&zeroed_null, &())
      .err()
      .expect("corrupted NicheInto<Null> Some with zeroed dyn_id should fail");
    assert!(
      err.to_string().contains("unregistered impl"),
      "unexpected error: {err}"
    );
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  fn test_arc_and_weak_dyn_validation() {
    let dangling: Weak<dyn TraitA> = {
      let a: Arc<dyn TraitA> = Arc::new(ImplA { value: 5 });
      Arc::downgrade(&a)
    };
    let bytes = to_bytes(&dangling, &()).unwrap();
    let archived = rspack_cacheable::rkyv::access::<
      rspack_cacheable::rkyv::Archived<Weak<dyn TraitA>>,
      rspack_cacheable::Error,
    >(&bytes)
    .unwrap();
    assert!(archived.upgrade().is_none());

    let arc_a: Arc<dyn TraitA> = Arc::new(ImplA { value: 123 });
    let dyn_id_bytes = arc_a.__dyn_id().to_le_bytes();
    let bytes = to_bytes(&arc_a, &()).unwrap();
    assert_eq!(
      from_bytes::<Arc<dyn TraitA>, ()>(&bytes, &())
        .unwrap()
        .read_a(),
      123
    );

    let err = from_bytes::<Arc<dyn TraitB>, ()>(&bytes, &())
      .err()
      .expect("cross-trait Arc deserialization should fail");
    assert!(
      err.to_string().contains("mismatched trait object type"),
      "unexpected error: {err}"
    );

    let offset = bytes
      .windows(dyn_id_bytes.len())
      .rposition(|window| window == dyn_id_bytes)
      .expect("serialized bytes should contain dyn_id");
    let mut zeroed = bytes;
    zeroed[offset..offset + 8].fill(0);
    let err = from_bytes::<Arc<dyn TraitA>, ()>(&zeroed, &())
      .err()
      .expect("zeroed Arc dyn_id should fail");
    assert!(
      err.to_string().contains("unregistered impl"),
      "unexpected error: {err}"
    );
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  #[should_panic(expected = "unregistered impl")]
  fn test_lookup_metadata_zero_dyn_id_panics() {
    let zero_meta = ArchivedDynMetadata::<<dyn TraitA as ArchiveUnsized>::Archived>::default();
    let _ = zero_meta.lookup_metadata();
  }

  #[test]
  #[cfg_attr(miri, ignore)]
  #[should_panic(expected = "mismatched trait object type")]
  fn test_lookup_metadata_mismatched_trait_panics() {
    let b = ImplB { value: 1 };
    let wrong_meta =
      ArchivedDynMetadata::<<dyn TraitA as ArchiveUnsized>::Archived>::new(TraitB::__dyn_id(&b));
    let _ = wrong_meta.lookup_metadata();
  }
}
