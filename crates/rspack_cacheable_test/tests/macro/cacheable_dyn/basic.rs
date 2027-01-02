use std::sync::{Arc, Weak};

use camino::Utf8Path as Path;
use rspack_cacheable::{
  CacheableContext, Error, enable_cacheable as cacheable, enable_cacheable_dyn as cacheable_dyn,
  from_bytes,
  rkyv::{self, Archived, ArchivedMetadata, access, with::Niche},
  to_bytes,
};

struct Context;
impl CacheableContext for Context {
  fn project_root(&self) -> Option<&Path> {
    None
  }
}

#[cacheable_dyn]
trait Animal {
  fn color(&self) -> &str;
  fn name(&self) -> &str;
}

#[cacheable]
struct Dog {
  color: String,
}
#[cacheable_dyn]
impl Animal for Dog {
  fn color(&self) -> &str {
    &self.color
  }
  fn name(&self) -> &str {
    "dog"
  }
}

#[cacheable]
struct Cat {
  color: String,
}
#[cacheable_dyn]
impl Animal for Cat {
  fn color(&self) -> &str {
    &self.color
  }
  fn name(&self) -> &str {
    "cat"
  }
}

#[cacheable]
struct Data {
  animal: Box<dyn Animal>,
}

#[test]
#[cfg_attr(miri, ignore)]
fn test_cacheable_dyn_macro() {
  let dog_data = Data {
    animal: Box::new(Dog {
      color: String::from("black"),
    }),
  };
  assert_eq!(dog_data.animal.name(), "dog");
  assert_eq!(dog_data.animal.color(), "black");
  let ctx = Context {};
  let bytes = to_bytes(&dog_data, &ctx).unwrap();
  let deserialize_data = from_bytes::<Data, Context>(&bytes, &ctx).unwrap();
  assert_eq!(deserialize_data.animal.name(), "dog");
  assert_eq!(deserialize_data.animal.color(), "black");

  let cat_data = Data {
    animal: Box::new(Cat {
      color: String::from("white"),
    }),
  };
  assert_eq!(cat_data.animal.name(), "cat");
  assert_eq!(cat_data.animal.color(), "white");
  let ctx = Context {};
  let bytes = to_bytes(&cat_data, &ctx).unwrap();
  let deserialize_data = from_bytes::<Data, Context>(&bytes, &ctx).unwrap();
  assert_eq!(deserialize_data.animal.name(), "cat");
  assert_eq!(deserialize_data.animal.color(), "white");
}

#[cacheable_dyn]
trait Pet {}
#[cacheable_dyn]
impl Pet for Dog {}

#[test]
fn reject_wrong_trait_for_same_concrete_type() {
  let dog = || Dog {
    color: String::new(),
  };
  let animal: Box<dyn Animal> = Box::new(dog());
  let bytes = to_bytes(&animal, &()).unwrap();
  assert!(from_bytes::<Box<dyn Pet>, _>(&bytes, &()).is_err());

  let animal: Arc<dyn Animal> = Arc::new(dog());
  let bytes = to_bytes(&animal, &()).unwrap();
  assert!(from_bytes::<Arc<dyn Pet>, _>(&bytes, &()).is_err());
}

#[test]
fn reject_unregistered_id_for_non_null_pointer() {
  #[cacheable]
  struct Unregistered(u64);
  impl Pet for Unregistered {
    fn __dyn_id(&self) -> u64 {
      self.0
    }
  }

  for id in [0, u64::MAX] {
    let pet: Box<dyn Pet> = Box::new(Unregistered(id));
    let bytes = to_bytes(&pet, &()).unwrap();
    assert!(from_bytes::<Box<dyn Pet>, _>(&bytes, &()).is_err());
  }
}

#[test]
#[should_panic(expected = "invalid cacheable_dyn metadata")]
fn reject_wrong_trait_in_direct_lookup() {
  let dog = Dog {
    color: String::new(),
  };
  ArchivedMetadata::<dyn Pet>::new(Animal::__dyn_id(&dog)).lookup_metadata();
}

#[test]
fn accept_empty_pointers() {
  #[cacheable]
  struct Optional(#[cacheable(with = Niche)] Option<Box<dyn Animal>>);

  let bytes = to_bytes(&Optional(None), &()).unwrap();
  assert!(from_bytes::<Optional, _>(&bytes, &()).unwrap().0.is_none());

  let weak: Weak<dyn Animal> = Weak::<Dog>::new();
  let bytes = rkyv::to_bytes::<Error>(&weak).unwrap();
  let archived = access::<Archived<Weak<dyn Animal>>, Error>(&bytes).unwrap();
  assert!(archived.upgrade().is_none());
}
