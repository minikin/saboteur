//! Doc.
use std::fmt;
#[cfg(all(test, unix))]
const A: u8 = 1;
pub struct S { a: u8, b: Vec<Vec<u8>> }
impl S {
    /// Doc.
    #[cfg(test)]
    fn t(&self) {}
    fn p(&self, x: bool, y: bool) -> bool { x && y || !x }
}
trait T { fn f(&self) -> u8 { 1 } }
#[cfg(not(test))]
fn main() { let c = || 1; println!("{}", c() - -1); }
#[test]
fn t() {} // note
#[cfg(any(test, windows))] mod w {}
#[cfg(test)]
mod tests { use super::*; #[test] fn a() { assert!(true); } }
