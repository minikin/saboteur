fn a(x: &[u8]) -> Option<u8> {
    #[cfg(test)]
    fn helper() {}
    // note
    let y = x.first()? << 1;
    match y { 0..=9 => Some(y), _ if y >= 3 => None, _ => return Some(b'\n') }
}
macro_rules! m { ($a:expr) => { $a }; }
