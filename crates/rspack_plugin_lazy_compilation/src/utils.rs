use rspack_util::concat_string;

const VALUE_DEP_PREFIX: &str = "rspack/LazyCompilation ";

pub fn calc_value_dependency_key(key: &str) -> String {
  concat_string!(VALUE_DEP_PREFIX, key)
}
