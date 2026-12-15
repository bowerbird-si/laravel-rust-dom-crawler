#![no_main]

use laravel_rust_dom_crawler_core::{Crawler, Limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Limits::new()
        .with_max_document_bytes(64 * 1024)
        .with_max_nodes(4096)
        .with_max_nesting_depth(64)
        .with_max_xpath_steps(50_000);
    let mut crawler = Crawler::new(Some("https://example.com/"), None).with_limits(limits);
    if crawler.add_content_bytes(data, Some("text/html")).is_ok() {
        let _ = crawler.filter("a[href]");
        let _ = crawler.filter("form");
        if let Ok(forms) = crawler.filter("form")
            && !forms.is_empty()
        {
            let _ = forms.form(None, None);
        }
        let _ = crawler.text(true);
        let _ = crawler.html();
    }
});
