mod greeting;

fn main() {
  let name = std::env::args().nth(1).unwrap_or_else(|| "world".into());
  println!("{}", greeting::greet(&name));
}
