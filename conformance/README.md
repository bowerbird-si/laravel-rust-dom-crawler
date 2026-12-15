# PHP conformance fixtures

This directory holds the PHP oracle for `symfony/dom-crawler` v8.2.1 and `symfony/css-selector` v8.2.1.

## Layout

- `php/`: Composer project pinning `symfony/dom-crawler` and `symfony/css-selector` at v8.2.1 via `composer.lock`, plus `generate.php`.
- `cases/`: Input case definitions grouped by area (`css_selector.json`, `uri_resolver.json`, `crawler_query.json`, `crawler_forms.json`).
- `fixtures/`: Self-contained generated fixtures (inputs plus PHP outputs and provenance headers) synced by follower ports via `kit parity sync`.

## Counting rule

`[fixtures] count` in `parity.toml` is the total number of entries across the `cases` arrays of every `conformance/fixtures/*.json` file.

## Regeneration

Run `scripts/kit parity regenerate` (which runs `conformance/generate.sh` in the pinned PHP image) or `scripts/kit parity check` to verify committed fixtures match PHP byte for byte.
