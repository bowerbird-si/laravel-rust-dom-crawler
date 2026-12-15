#![no_main]

use laravel_rust_dom_crawler_core::UriResolver;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(input) = std::str::from_utf8(data) {
        let _ = UriResolver::resolve(input, Some("https://example.com/a/b/page.html?q=1#top"));
        let _ = UriResolver::resolve(input, None);
    }
});
