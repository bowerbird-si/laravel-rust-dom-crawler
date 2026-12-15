#![no_main]

use laravel_rust_dom_crawler_core::{Crawler, Limits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(xpath) = std::str::from_utf8(data) {
        let limits = Limits::new()
            .with_max_xpath_bytes(4096)
            .with_max_xpath_depth(32)
            .with_max_xpath_steps(10_000);
        let mut crawler = Crawler::new(None, None).with_limits(limits);
        if crawler
            .add_html_content(
                "<html><body><div id=\"a\" class=\"x y\"><p>One</p><p>Two</p></div></body></html>",
                "UTF-8",
            )
            .is_ok()
        {
            let _ = crawler.filter_xpath(xpath);
            let _ = crawler.evaluate(xpath);
        }
    }
});
