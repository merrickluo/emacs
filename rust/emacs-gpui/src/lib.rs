/// Minimal ABI version symbol for Phase 0 smoke testing.
#[unsafe(no_mangle)]
pub extern "C" fn gpui_abi_version() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use super::gpui_abi_version;

    #[test]
    fn abi_version_is_positive() {
        assert_eq!(gpui_abi_version(), 1);
    }
}
