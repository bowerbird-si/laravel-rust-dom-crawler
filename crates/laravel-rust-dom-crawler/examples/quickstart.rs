//! Quick start example compiled and executed in CI.

use laravel_rust_dom_crawler::{Crawler, CssSelectorConverter, Error};

fn main() -> Result<(), Error> {
    // 1. Compile a CSS3/4 selector to XPath 1.0
    let converter = CssSelectorConverter::html();
    let xpath = converter.to_xpath("article.post > h2 + p")?;
    println!("Compiled XPath: {xpath}");

    // 2. Crawl an HTML document with base URI resolution
    let html = r#"
        <!doctype html>
        <html lang="en">
          <body>
            <article class="post">
              <h2>Release Notes</h2>
              <p>DOM crawling and CSS selector compilation in Rust.</p>
              <a href="/guides/getting-started">Read the guide</a>
            </article>
            <form action="/subscribe" method="post">
              <input type="email" name="email" value="">
              <input type="checkbox" name="updates" value="yes">
              <button type="submit">Subscribe</button>
            </form>
          </body>
        </html>
    "#;

    let crawler = Crawler::from_html(html, Some("https://example.com/news/"), None)?;
    let summary = crawler.filter("article.post > h2 + p")?.text(true)?;
    println!("Summary: {summary}");

    // 3. Resolve a link relative to the page URI
    let link = crawler.select_link("Read the guide")?.link("get")?;
    println!("Guide URL: {}", link.uri()?);

    // 4. Populate and inspect an HTML form
    let mut form = crawler.select_button("Subscribe")?.form(None, None)?;
    form.set_field("email", "reader@example.com")?;
    if let Some(checkbox) = form.get_field_mut("updates")?.as_choice_mut() {
        checkbox.tick()?;
    }
    println!("Form target: {} {}", form.method(), form.uri()?);
    println!("Form values: {:?}", form.values());

    Ok(())
}
