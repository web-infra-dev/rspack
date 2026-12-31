use std::{fmt::Debug, hash::Hash, sync::Arc};

use memchr::{memchr2, memmem::Finder};
use regex::RegexBuilder;
use regex_syntax::{
  hir::{
    Hir, HirKind, Look,
    literal::{ExtractKind, Literal},
  },
  is_meta_character,
};
use regress::Match;
use rspack_error::{Error, error};

#[derive(Clone)]
pub struct HashRegressRegex {
  pub regex: regress::Regex,
  expr: String,
  flags: String,
}

impl Hash for HashRegressRegex {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.expr.hash(state);
    self.flags.hash(state)
  }
}

impl Debug for HashRegressRegex {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    Debug::fmt(&self.regex, f)
  }
}

impl HashRegressRegex {
  pub(crate) fn new(expr: &str, flags: &str) -> Result<Self, Error> {
    match regress::Regex::with_flags(expr, flags) {
      Ok(regex) => Ok(Self {
        regex,
        expr: expr.to_string(),
        flags: flags.to_string(),
      }),
      Err(err) => Err(error!(
        "Can't construct regex `/{expr}/{flags}`, original error message: {err}"
      )),
    }
  }

  fn find(&self, text: &str) -> Option<Match> {
    self.regex.find(text)
  }
}

#[derive(Clone)]
pub struct HashRustRegex {
  pub regex: regex::Regex,
  expr: String,
  flags: String,
}

impl Hash for HashRustRegex {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.expr.hash(state);
    self.flags.hash(state)
  }
}

impl Debug for HashRustRegex {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    Debug::fmt(&self.regex, f)
  }
}

impl HashRustRegex {
  pub(crate) fn new(expr: &str, flags: &str) -> Result<Self, Error> {
    let mut builder = RegexBuilder::new(expr);
    for flag in flags.chars() {
      match flag {
        'i' => {
          builder.case_insensitive(true);
        }
        'm' => {
          builder.multi_line(true);
        }
        's' => {
          builder.dot_matches_new_line(true);
        }
        'u' => {
          builder.unicode(true);
        }
        // Keep JS regexp flags for metadata compatibility.
        'g' | 'y' => {}
        _ => {
          return Err(error!("Unsupported regex flag `{flag}` for rust regex"));
        }
      }
    }
    match builder.build() {
      Ok(regex) => Ok(Self {
        regex,
        expr: expr.to_string(),
        flags: flags.to_string(),
      }),
      Err(err) => Err(error!(
        "Can't construct rust regex `/{expr}/{flags}`, original error message: {err}"
      )),
    }
  }
}

/// Share the compiled searcher without increasing the size of every Algo.
#[derive(Clone, Debug)]
pub struct LiteralSearcher(Arc<Finder<'static>>);

impl Hash for LiteralSearcher {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.0.needle().hash(state);
  }
}

impl LiteralSearcher {
  fn new(needle: &[u8]) -> Self {
    Self(Arc::new(Finder::new(needle).into_owned()))
  }

  pub(super) fn find(&self, text: &str) -> Option<std::ops::Range<usize>> {
    let start = self.0.find(text.as_bytes())?;
    Some(start..start + self.0.needle().len())
  }
}

/// A literal path component between separators, optionally followed by [^.].
#[derive(Clone, Debug, Hash)]
pub struct Segment {
  literal: LiteralSearcher,
  require_non_dot: bool,
}

impl Segment {
  fn try_compile(expr: &str) -> Option<Self> {
    const SEP: &str = r"[\\/]";
    let rest = expr.strip_prefix(SEP)?;
    let (rest, require_non_dot) = match rest.strip_suffix("[^.]") {
      Some(rest) => (rest, true),
      None => (rest, false),
    };
    let segment = rest.strip_suffix(SEP)?;
    if segment.is_empty() || segment.contains('/') || segment.chars().any(is_meta_character) {
      return None;
    }
    Some(Self {
      literal: LiteralSearcher::new(segment.as_bytes()),
      require_non_dot,
    })
  }

  pub(super) fn find(&self, text: &str) -> Option<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let finder = &self.literal.0;
    let len = finder.needle().len();
    let mut start = 0;
    while bytes.len() - start >= len + 2 {
      // Leave room for both separators. The offset points just before the literal.
      let left = start + finder.find(&bytes[start + 1..bytes.len() - 1])?;
      let right = left + len + 1;
      if matches!(bytes[left], b'/' | b'\\') && matches!(bytes[right], b'/' | b'\\') {
        let end = right + 1;
        if !self.require_non_dot {
          return Some(left..end);
        }
        // [^.] consumes a character. A hidden directory can precede a later match.
        let next = text[end..].chars().next()?;
        if next != '.' {
          return Some(left..end + next.len_utf8());
        }
      }
      // The literal contains no separator, so no valid match can start
      // before the next separator. It might be right at the end of the literal.
      start = right + memchr2(b'/', b'\\', &bytes[right..])?;
    }
    None
  }
}

/// A masked comparison for up to eight trailing bytes. Cloning an Algo copies
/// these two words so the matcher can be reused without cloning a string.
#[derive(Clone, Debug, Hash)]
pub struct ShortSuffix {
  mask: u64,
  value: u64,
}

impl ShortSuffix {
  fn new(bytes: &[u8], ignore_case: bool) -> Self {
    // Store the suffix in the low bytes in the same order as tail_word.
    let mut mask = 0;
    let mut value = 0;
    for &byte in bytes {
      // Clear the ASCII case bit only at letters, keeping punctuation exact.
      let bits = if ignore_case && byte.is_ascii_alphabetic() {
        0xdf
      } else {
        0xff
      };
      mask = (mask << 8) | u64::from(bits);
      value = (value << 8) | u64::from(byte & bits);
    }
    Self { mask, value }
  }

  #[inline]
  fn matches(&self, tail: u64) -> bool {
    tail & self.mask == self.value
  }
}

#[inline]
fn tail_word(text: &str) -> u64 {
  let bytes = text.as_bytes();
  if let Some(tail) = bytes.last_chunk::<8>() {
    return u64::from_be_bytes(*tail);
  }
  // Zero padding cannot match a missing byte because short suffixes exclude NUL.
  bytes.iter().fold(0, |word, &b| (word << 8) | u64::from(b))
}

#[derive(Clone, Debug, Hash)]
pub enum Algo {
  /// Exact suffixes can be tested without invoking the JS regex engine.
  EndWith(EndWith),
  Contains(LiteralSearcher),
  Segment(Segment),
  RustRegex(HashRustRegex),
  Regress(HashRegressRegex),
}

impl Algo {
  pub(crate) fn new(expr: &str, flags: &str) -> Result<Algo, Error> {
    if let Some(algo) = Self::try_compile(expr, flags) {
      return Ok(algo);
    }
    HashRegressRegex::new(expr, flags).map(Algo::Regress)
  }

  fn try_compile(expr: &str, flags: &str) -> Option<Self> {
    // Avoid building HIR for plain path segments and unescaped literals.
    if flags.is_empty() {
      if let Some(segment) = Segment::try_compile(expr) {
        return Some(Self::Segment(segment));
      }
      // A finder uses more memory than the regex for zero or one byte.
      if expr.len() > 1 && !expr.chars().any(is_meta_character) {
        return Some(Self::Contains(LiteralSearcher::new(expr.as_bytes())));
      }
    }

    // Only suffix tests support 'g' and 'i'. Sticky and other flags need JS semantics.
    let mut ignore_case = false;
    for flag in flags.chars() {
      match flag {
        'i' => ignore_case = true,
        'g' => {}
        _ => return None,
      }
    }

    let hir = regex_syntax::parse(expr).ok()?;
    match hir.kind() {
      HirKind::Literal(lit) if flags.is_empty() && lit.0.len() > 1 && is_escaped_literal(expr) => {
        Some(Self::Contains(LiteralSearcher::new(&lit.0)))
      }
      HirKind::Concat(parts)
        if parts[0].kind() != &HirKind::Look(Look::Start)
          && parts[parts.len() - 1].kind() == &HirKind::Look(Look::End) =>
      {
        EndWith::try_compile(&hir, ignore_case).map(Self::EndWith)
      }
      _ => None,
    }
  }

  pub(crate) fn new_rust_regex(expr: &str, flags: &str) -> Result<Algo, Error> {
    HashRustRegex::new(expr, flags).map(Algo::RustRegex)
  }

  pub(crate) fn test(&self, text: &str) -> bool {
    match self {
      Self::EndWith(suffix) => suffix.test(text),
      Self::Contains(literal) => literal.0.find(text.as_bytes()).is_some(),
      Self::Segment(segment) => segment.find(text).is_some(),
      Self::RustRegex(regex) => regex.regex.is_match(text),
      Self::Regress(regex) => regex.find(text).is_some(),
    }
  }
}

/// Compiled suffixes for boolean tests. Cloning a regex copies the compiled
/// candidates so it can be reused without parsing its source again.
#[derive(Clone, Debug, Hash)]
pub enum EndWith {
  // Inline a single short suffix to avoid a separate allocation.
  Short(ShortSuffix),
  Shorts(Box<[ShortSuffix]>),
  Strings {
    pats: Box<[String]>,
    ignore_case: bool,
  },
}

impl EndWith {
  fn try_compile(hir: &Hir, ignore_case: bool) -> Option<Self> {
    let seq = regex_syntax::hir::literal::Extractor::new()
      .kind(ExtractKind::Suffix)
      .extract(hir);
    if !seq.is_exact() {
      return None;
    }

    let literals = seq.literals()?;
    if literals.iter().all(|lit| {
      let bytes = lit.as_bytes();
      (1..=8).contains(&bytes.len()) && bytes.is_ascii() && !bytes.contains(&0)
    }) {
      let pack = |lit: &Literal| ShortSuffix::new(lit.as_bytes(), ignore_case);
      return Some(match literals {
        [lit] => Self::Short(pack(lit)),
        _ => Self::Shorts(literals.iter().map(pack).collect()),
      });
    }

    if ignore_case && !literals.iter().all(|lit| lit.as_bytes().is_ascii()) {
      return None;
    }
    let pats = literals
      .iter()
      .map(|lit| {
        let mut pat = String::from_utf8_lossy(lit.as_bytes()).into_owned();
        if ignore_case {
          pat.make_ascii_lowercase();
        }
        pat
      })
      .collect();
    Some(Self::Strings { pats, ignore_case })
  }

  #[inline]
  fn test(&self, text: &str) -> bool {
    match self {
      Self::Short(suffix) => suffix.matches(tail_word(text)),
      Self::Shorts(suffixes) => {
        let tail = tail_word(text);
        suffixes.iter().any(|suffix| suffix.matches(tail))
      }
      Self::Strings { pats, ignore_case } => {
        if *ignore_case {
          return pats
            .iter()
            .any(|pat| ends_with_ascii_case_insensitive(text, pat));
        }
        // The common single-suffix case only needs one string comparison.
        let Some((first, rest)) = pats.split_first() else {
          return false;
        };
        text.ends_with(first) || rest.iter().any(|pat| text.ends_with(pat))
      }
    }
  }
}

// HIR can fold other syntax into a literal. Only accept plain text and
// escaped punctuation: e.g. `\a` means "a" in JS but a bell in regex-syntax.
fn is_escaped_literal(expr: &str) -> bool {
  let mut chars = expr.chars();
  while let Some(c) = chars.next() {
    if c == '\\' {
      if !matches!(chars.next(), Some(c) if c == '/' || is_meta_character(c)) {
        return false;
      }
    } else if is_meta_character(c) {
      return false;
    }
  }
  true
}

fn ends_with_ascii_case_insensitive(s: &str, lowercase_pat: &str) -> bool {
  let s_bytes = s.as_bytes();
  let pat_bytes = lowercase_pat.as_bytes();
  let s_len = s_bytes.len();
  let pat_len = pat_bytes.len();

  if pat_len > s_len {
    return false;
  }

  let start = s_len - pat_len;
  for i in 0..pat_len {
    if s_bytes[start + i].to_ascii_lowercase() != pat_bytes[i] {
      return false;
    }
  }
  true
}

#[cfg(test)]
mod test_algo {
  use super::*;

  impl Algo {
    fn is_end_with(&self) -> bool {
      matches!(self, Self::EndWith(_))
    }

    fn is_regress(&self) -> bool {
      matches!(self, Self::Regress(..))
    }

    fn is_rust_regex(&self) -> bool {
      matches!(self, Self::RustRegex(..))
    }
  }

  #[test]
  fn should_use_end_with_algo_with_i_flag() {
    assert!(Algo::new("\\.js$", "").unwrap().is_end_with());
    assert!(Algo::new("\\.js$", "i").unwrap().is_end_with());
  }

  #[test]
  fn end_with_ignore_case_matches_ascii_suffix() {
    let algo = Algo::new("\\.js$", "i").unwrap();
    assert!(algo.is_end_with());
    assert!(algo.test("file.js"));
    assert!(algo.test("file.JS"));
    assert!(algo.test("file.Js"));
    assert!(algo.test("file.jS"));
    assert!(!algo.test("filejsx"));
  }

  #[test]
  fn end_with_ignore_case_matches_regress_for_ascii() {
    let algo = Algo::new("\\.js$", "i").unwrap();
    let regress = HashRegressRegex::new("\\.js$", "i").unwrap();
    let samples = [
      "", "file", "file.js", "file.JS", "file.Js", "file.jS", "FILE.JS", "foo.jsx", "foojson",
      "foo.JSON",
    ];

    for s in samples {
      assert_eq!(algo.test(s), regress.find(s).is_some(), "mismatch on {s}");
    }
  }

  #[test]
  fn correct_end_with() {
    for (pattern, suffixes) in [
      (r"\.js$", &[".js"][..]),
      (r"\.(jsx?|tsx?)$", &[".jsx", ".tsx", ".js", ".ts"]),
      (r"\.(svg|png)$", &[".svg", ".png"]),
    ] {
      let algo = Algo::new(pattern, "").unwrap();
      assert!(algo.is_end_with());
      for suffix in suffixes {
        assert!(algo.test(suffix));
        assert!(algo.test(&format!("src/index{suffix}")));
        assert!(!algo.test(&suffix[1..]));
        assert!(!algo.test(&format!("src/index{suffix}.map")));
      }
    }
  }

  #[test]
  fn check_slow_path() {
    // this is a full match
    assert!(Algo::new("^\\.(svg|png)$", "").unwrap().is_regress());
    // wildcard match
    assert!(Algo::new("\\..(svg|png)$", "").unwrap().is_regress());
  }

  #[test]
  fn check_rust_regex_path() {
    assert!(
      Algo::new_rust_regex("^\\.(svg|png)$", "")
        .unwrap()
        .is_rust_regex()
    );
    assert!(Algo::new_rust_regex("\\.js$", "").unwrap().is_rust_regex());
  }

  #[test]
  fn rust_regex_flags() {
    let regex = Algo::new_rust_regex("foo", "g").unwrap();
    assert!(regex.test("foo"));
  }

  #[test]
  fn sticky_flag_should_not_use_end_with_fast_path() {
    // In JS, `/\.js$/y.test("foo.js")` is false because the sticky flag forces
    // the match to start at lastIndex (0 by default), so the suffix-only check
    // is not semantically correct. We therefore must not use the EndWith fast path.
    let algo = Algo::new("\\.js$", "y").unwrap();
    let regress = HashRegressRegex::new("\\.js$", "y").unwrap();

    assert!(algo.is_regress());
    let samples = ["foo.js", "bar.jsx", ".js", "js"];
    for s in samples {
      assert_eq!(algo.test(s), regress.find(s).is_some(), "mismatch on {s}");
    }
  }
}
