#![no_main]

use laravel_rust_dom_crawler_core::{Crawler, Limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(input) = std::str::from_utf8(data) {
        let limits = Limits::new()
            .with_max_document_bytes(64 * 1024)
            .with_max_nodes(4096)
            .with_max_nesting_depth(64)
            .with_max_xpath_steps(50_000);
        let mut crawler = Crawler::new(None, None).with_limits(limits);
        if crawler.add_xml_content(input).is_ok() {
            let _ = crawler.filter_xpath("//*");
            let _ = crawler.text(true);
        }
    }
});
