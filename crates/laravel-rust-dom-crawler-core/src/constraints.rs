//! Selector assertion helpers matching `Symfony\Component\DomCrawler\Test\Constraint\*`
//! (v8.2.1, MIT).

use crate::crawler::Crawler;
use crate::error::Result;

/// Result of evaluating a DOM selector constraint against a [`Crawler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintCheck {
    /// Whether the constraint matched.
    pub matched: bool,
    /// Human-readable description of the constraint or failure reason.
    pub description: String,
}

/// Checks that at least one node matches `selector`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerSelectorExists`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn selector_exists(crawler: &Crawler, selector: &str) -> Result<ConstraintCheck> {
    let matched = !crawler.filter(selector)?.is_empty();
    Ok(ConstraintCheck {
        matched,
        description: format!("the Crawler matches selector \"{selector}\""),
    })
}

/// Checks that exactly `expected_count` nodes match `selector`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerSelectorCount`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn selector_count(crawler: &Crawler, expected_count: usize, selector: &str) -> Result<ConstraintCheck> {
    let actual = crawler.filter(selector)?.count();
    Ok(ConstraintCheck {
        matched: actual == expected_count,
        description: format!(
            "the Crawler selector \"{selector}\" was expected to be found {expected_count} time(s) but was found {actual} time(s)"
        ),
    })
}

/// Checks that the first node matching `selector` has normalized text equal to `expected_text`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerSelectorTextSame`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn selector_text_same(crawler: &Crawler, selector: &str, expected_text: &str) -> Result<ConstraintCheck> {
    let filtered = crawler.filter(selector)?;
    let matched = if filtered.is_empty() {
        false
    } else {
        filtered.text(true)?.trim() == expected_text
    };
    Ok(ConstraintCheck {
        matched,
        description: format!(
            "the Crawler has a node matching selector \"{selector}\" with content \"{expected_text}\""
        ),
    })
}

/// Checks that the first node matching `selector` has normalized text containing `expected_text`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerSelectorTextContains`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn selector_text_contains(
    crawler: &Crawler,
    selector: &str,
    expected_text: &str,
) -> Result<ConstraintCheck> {
    let filtered = crawler.filter(selector)?;
    if filtered.is_empty() {
        return Ok(ConstraintCheck {
            matched: false,
            description: format!("the Crawler has a node matching selector \"{selector}\""),
        });
    }
    let node_text = filtered.text(true)?;
    let matched = node_text.contains(expected_text);
    Ok(ConstraintCheck {
        matched,
        description: format!(
            "the text \"{node_text}\" of the node matching selector \"{selector}\" contains \"{expected_text}\""
        ),
    })
}

/// Checks that any node matching `selector` has normalized text equal to `expected_text`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerAnySelectorTextSame`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn any_selector_text_same(
    crawler: &Crawler,
    selector: &str,
    expected_text: &str,
) -> Result<ConstraintCheck> {
    let filtered = crawler.filter(selector)?;
    let matched = if filtered.is_empty() {
        false
    } else {
        filtered
            .each(|node, _| node.text(true).map(|t| t.trim().to_owned()))
            .into_iter()
            .any(|res| res.is_ok_and(|t| t == expected_text))
    };
    Ok(ConstraintCheck {
        matched,
        description: format!(
            "the Crawler has at least a node matching selector \"{selector}\" with content \"{expected_text}\""
        ),
    })
}

/// Checks that any node matching `selector` has normalized text containing `expected_text`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerAnySelectorTextContains`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn any_selector_text_contains(
    crawler: &Crawler,
    selector: &str,
    expected_text: &str,
) -> Result<ConstraintCheck> {
    let filtered = crawler.filter(selector)?;
    if filtered.is_empty() {
        return Ok(ConstraintCheck {
            matched: false,
            description: format!("the Crawler has a node matching selector \"{selector}\""),
        });
    }
    let matched = filtered
        .each(|node, _| node.text(true))
        .into_iter()
        .any(|res| res.is_ok_and(|t| t.contains(expected_text)));
    Ok(ConstraintCheck {
        matched,
        description: format!(
            "the text of any node matching selector \"{selector}\" contains \"{expected_text}\""
        ),
    })
}

/// Checks that the first node matching `selector` has an attribute `attribute` whose trimmed value
/// equals `expected_value`.
///
/// Mirrors `Symfony\Component\DomCrawler\Test\Constraint\CrawlerSelectorAttributeValueSame`.
///
/// # Errors
///
/// Returns [`crate::Error`] if `selector` is invalid.
pub fn selector_attribute_value_same(
    crawler: &Crawler,
    selector: &str,
    attribute: &str,
    expected_value: &str,
) -> Result<ConstraintCheck> {
    let filtered = crawler.filter(selector)?;
    let matched = if filtered.is_empty() {
        false
    } else {
        filtered
            .attr(attribute)?
            .is_some_and(|val| val.trim() == expected_value)
    };
    Ok(ConstraintCheck {
        matched,
        description: format!(
            "the Crawler has a node matching selector \"{selector}\" with attribute \"{attribute}\" of value \"{expected_value}\""
        ),
    })
}
