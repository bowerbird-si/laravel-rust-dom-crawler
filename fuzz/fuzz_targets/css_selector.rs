#![no_main]

use laravel_rust_dom_crawler_core::{CssSelectorConverter, Limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(input) = std::str::from_utf8(data) {
        let limits = Limits::new()
            .with_max_selector_bytes(4096)
            .with_max_selector_parts(128)
            .with_max_selector_nesting(8);
        let html = CssSelectorConverter::html()
            .with_limits(limits)
            .with_cache_capacity(0);
        let _ = html.to_xpath(input);
        let xml = CssSelectorConverter::xml()
            .with_limits(limits)
            .with_cache_capacity(0);
        let _ = xml.to_xpath(input);
    }
});
