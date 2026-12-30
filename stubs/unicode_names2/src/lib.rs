/// "\N{...}" escapes are not supported: the parser reports them as errors.
pub fn character(_name: &str) -> Option<char> {
    None
}
