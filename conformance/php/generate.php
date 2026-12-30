<?php

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use Symfony\Component\CssSelector\CssSelectorConverter;
use Symfony\Component\DomCrawler\Crawler;
use Symfony\Component\DomCrawler\Field\ChoiceFormField;
use Symfony\Component\DomCrawler\Field\FileFormField;
use Symfony\Component\DomCrawler\Field\FormField;
use Symfony\Component\DomCrawler\Form;
use Symfony\Component\DomCrawler\UriResolver;

$casesDir = dirname(__DIR__) . '/cases';
$outDir = dirname(__DIR__) . '/fixtures';
@mkdir($outDir, 0o755, true);

$installed = json_decode((string) file_get_contents(__DIR__ . '/vendor/composer/installed.json'), true, flags: JSON_THROW_ON_ERROR);
$versions = [];
foreach ($installed['packages'] ?? $installed as $package) {
    $versions[$package['name']] = $package['version'];
}
ksort($versions);

$files = glob($casesDir . '/*.json') ?: [];
sort($files);

foreach ($files as $file) {
    $group = basename($file, '.json');
    $cases = json_decode((string) file_get_contents($file), true, flags: JSON_THROW_ON_ERROR);
    if ($group === 'crawler_query') {
        // Exercise both ID spellings on each element in the same PHP run.
        foreach (['p', 'div', 'span'] as $tag) {
            foreach (['id', 'xml:id'] as $attribute) {
                $cases['cases'][] = [
                    'id' => "crawler-id-$tag-" . str_replace(':', '-', $attribute),
                    'op' => 'crawler',
                    'content' => "<$tag $attribute='target'>x</$tag>",
                    'inspect' => ['op' => 'evaluate', 'xpath' => "count(id('target'))"],
                ];
            }
        }
    }
    $out = [];
    foreach ($cases['cases'] as $case) {
        $entry = $case;
        $entry['out'] = dispatch($case);
        $out[] = $entry;
    }
    $fixture = [
        'format_version' => 1,
        'generated_by' => [
            'generator' => 'conformance/php/generate.php',
            'php' => PHP_VERSION,
            'packages' => $versions,
        ],
        'group' => $group,
        'cases' => $out,
    ];
    file_put_contents(
        "$outDir/$group.json",
        json_encode($fixture, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n"
    );
}

/** @param array<string, mixed> $case */
function dispatch(array $case): array
{
    try {
        $result = match ($case['op']) {
            'css_to_xpath' => runCssToXPath($case),
            'uri_resolve' => runUriResolve($case),
            'xpath_literal' => runXPathLiteral($case),
            'crawler' => runCrawler($case),
            'form' => runForm($case),
            default => throw new InvalidArgumentException("Unknown op: {$case['op']}"),
        };

        return array_merge(['ok' => true], $result);
    } catch (Throwable $e) {
        $shortClass = (new ReflectionClass($e))->getShortName();

        return [
            'ok' => false,
            'error_class' => $shortClass,
            'message' => $e->getMessage(),
        ];
    }
}

/** @param array<string, mixed> $case */
function runCssToXPath(array $case): array
{
    $html = (bool) ($case['html'] ?? true);
    $prefix = (string) ($case['prefix'] ?? 'descendant-or-self::');
    $converter = new CssSelectorConverter($html);

    return [
        'xpath' => $converter->toXPath((string) $case['selector'], $prefix),
    ];
}

/** @param array<string, mixed> $case */
function runUriResolve(array $case): array
{
    $uri = (string) $case['uri'];
    $baseUri = array_key_exists('base_uri', $case) ? ($case['base_uri'] === null ? null : (string) $case['base_uri']) : null;

    return [
        'uri' => UriResolver::resolve($uri, $baseUri),
    ];
}

/** @param array<string, mixed> $case */
function runXPathLiteral(array $case): array
{
    return [
        'literal' => Crawler::xpathLiteral((string) $case['value']),
    ];
}

/** @param array<string, mixed> $case */
function runCrawler(array $case): array
{
    $uri = isset($case['uri']) ? (string) $case['uri'] : null;
    $baseHref = isset($case['base_href']) ? (string) $case['base_href'] : null;
    $crawler = new Crawler(null, $uri, $baseHref);

    if (isset($case['default_namespace_prefix'])) {
        $crawler->setDefaultNamespacePrefix((string) $case['default_namespace_prefix']);
    }
    foreach ($case['namespaces'] ?? [] as $prefix => $ns) {
        $crawler->registerNamespace((string) $prefix, (string) $ns);
    }

    $mode = (string) ($case['mode'] ?? 'auto');
    // `content_hex` gives the content as bytes, for text that is not UTF-8.
    $hex = $case['content_hex'] ?? null;
    if (is_string($hex)) {
        $content = (string) hex2bin($hex);
        $charset = (string) ($case['charset'] ?? 'UTF-8');
        match ($mode) {
            'html' => $crawler->addHtmlContent($content, $charset),
            'auto' => $crawler->addContent($content, isset($case['content_type']) ? (string) $case['content_type'] : null),
            default => $crawler->addXmlContent($content, $charset),
        };
    } elseif (array_key_exists('content', $case) && $case['content'] !== null) {
        $content = (string) $case['content'];
        $charset = (string) ($case['charset'] ?? 'UTF-8');
        match ($mode) {
            'html' => $crawler->addHtmlContent($content, $charset),
            'xml' => $crawler->addXmlContent($content, $charset),
            'auto' => $crawler->addContent($content, isset($case['content_type']) ? (string) $case['content_type'] : null),
            default => throw new InvalidArgumentException("Unknown mode: $mode"),
        };
    }

    foreach ($case['steps'] ?? [] as $step) {
        $op = (string) $step['op'];
        if ($op === 'clear') {
            $crawler->clear();
            continue;
        }
        $next = match ($op) {
            'filter' => $crawler->filter((string) $step['selector']),
            'filter_xpath' => $crawler->filterXPath((string) $step['xpath']),
            'eq' => $crawler->eq((int) $step['index']),
            'first' => $crawler->first(),
            'last' => $crawler->last(),
            'slice' => $crawler->slice((int) ($step['offset'] ?? 0), isset($step['length']) ? (int) $step['length'] : null),
            'children' => $crawler->children(isset($step['selector']) ? (string) $step['selector'] : null),
            'siblings' => $crawler->siblings(),
            'next_all' => $crawler->nextAll(),
            'previous_all' => $crawler->previousAll(),
            'ancestors' => $crawler->ancestors(),
            'closest' => $crawler->closest((string) $step['selector']),
            'select_link' => $crawler->selectLink((string) $step['value']),
            'select_image' => $crawler->selectImage((string) $step['value']),
            'select_button' => $crawler->selectButton((string) $step['value']),
            'reduce_has_attr' => $crawler->reduce(static fn (Crawler $node): bool => $node->attr((string) $step['attr']) !== null),
            'reduce_even_index' => $crawler->reduce(static fn (Crawler $node, int $i): bool => $i % 2 === 0),
            default => throw new InvalidArgumentException("Unknown step op: $op"),
        };
        if ($next === null) {
            return ['value' => null];
        }
        $crawler = $next;
    }

    $inspect = $case['inspect'];
    $inspectOp = (string) $inspect['op'];

    return match ($inspectOp) {
        'count' => ['value' => $crawler->count()],
        'uri' => ['value' => $crawler->getUri()],
        'base_href' => ['value' => $crawler->getBaseHref()],
        'node_name' => ['value' => $crawler->nodeName()],
        'text' => ['value' => $crawler->text(
            array_key_exists('default', $inspect) ? ($inspect['default'] === null ? null : (string) $inspect['default']) : null,
            (bool) ($inspect['normalize_whitespace'] ?? true)
        )],
        'inner_text' => ['value' => $crawler->innerText((bool) ($inspect['normalize_whitespace'] ?? true))],
        'html' => ['value' => $crawler->html(
            array_key_exists('default', $inspect) ? ($inspect['default'] === null ? null : (string) $inspect['default']) : null
        )],
        'outer_html' => ['value' => $crawler->outerHtml()],
        'attr' => ['value' => $crawler->attr(
            (string) $inspect['name'],
            array_key_exists('default', $inspect) ? ($inspect['default'] === null ? null : (string) $inspect['default']) : null
        )],
        'extract' => ['value' => $crawler->extract($inspect['attributes'])],
        'each_text' => ['value' => $crawler->each(static fn (Crawler $node): string => $node->text())],
        'each_node_name' => ['value' => $crawler->each(static fn (Crawler $node): string => $node->nodeName())],
        'matches' => ['value' => $crawler->matches((string) $inspect['selector'])],
        'evaluate' => inspectEvaluate($crawler, (string) $inspect['xpath']),
        'link' => inspectUriElement($crawler->link((string) ($inspect['method'] ?? 'get'))),
        'links' => ['value' => array_map(static fn ($el) => inspectUriElement($el)['value'], $crawler->links())],
        'image' => inspectUriElement($crawler->image()),
        'images' => ['value' => array_map(static fn ($el) => inspectUriElement($el)['value'], $crawler->images())],
        'constraint' => inspectConstraint($crawler, $inspect),
        default => throw new InvalidArgumentException("Unknown inspect op: $inspectOp"),
    };
}

function inspectEvaluate(Crawler $crawler, string $xpath): array
{
    $res = $crawler->evaluate($xpath);
    if ($res instanceof Crawler) {
        return [
            'kind' => 'nodes',
            'node_names' => $res->each(static fn (Crawler $n): string => $n->nodeName()),
            'texts' => $res->each(static fn (Crawler $n): string => $n->text()),
        ];
    }

    return [
        'kind' => 'scalars',
        'values' => $res,
    ];
}

function inspectUriElement(object $el): array
{
    return [
        'value' => [
            'uri' => $el->getUri(),
            'method' => $el->getMethod(),
            'node_name' => $el->getNode()->nodeName,
        ],
    ];
}

/** @param array<string, mixed> $inspect */
function inspectConstraint(Crawler $crawler, array $inspect): array
{
    $selector = (string) $inspect['selector'];
    $kind = (string) $inspect['kind'];

    $matched = match ($kind) {
        'exists' => $crawler->filter($selector)->count() > 0,
        'count' => $crawler->filter($selector)->count() === (int) $inspect['count'],
        'text_same' => ($f = $crawler->filter($selector))->count() > 0 && trim($f->text(null, true)) === (string) $inspect['expected'],
        'text_contains' => ($f = $crawler->filter($selector))->count() > 0 && str_contains($f->text(null, true), (string) $inspect['expected']),
        'any_text_same' => ($f = $crawler->filter($selector))->count() > 0 && in_array((string) $inspect['expected'], $f->each(static fn (Crawler $n) => trim($n->text(null, true))), true),
        'any_text_contains' => ($f = $crawler->filter($selector))->count() > 0 && count(array_filter($f->each(static fn (Crawler $n) => $n->text(null, true)), static fn (string $t) => str_contains($t, (string) $inspect['expected']))) > 0,
        'attr_same' => ($f = $crawler->filter($selector))->count() > 0 && $f->attr((string) $inspect['attribute']) !== null && trim((string) $f->attr((string) $inspect['attribute'])) === (string) $inspect['expected'],
        default => throw new InvalidArgumentException("Unknown constraint kind: $kind"),
    };

    return ['value' => $matched];
}

/** @param array<string, mixed> $case */
function runForm(array $case): array
{
    $uri = isset($case['uri']) ? (string) $case['uri'] : null;
    $baseHref = isset($case['base_href']) ? (string) $case['base_href'] : null;
    $html = (string) $case['html'];
    // `action_query_pairs` fills `%QUERY%` with that many `k1=1&k2=1&…` pairs, which is how
    // `max_input_vars` counts the variables of a query.
    if (isset($case['action_query_pairs'])) {
        $html = str_replace('%QUERY%', implode('&', array_map(static fn (int $i): string => "k$i=1", range(1, (int) $case['action_query_pairs']))), $html);
    }
    $crawler = new Crawler($html, $uri, $baseHref);

    $sel = $case['select'];
    $target = match ($sel['by']) {
        'button' => $crawler->selectButton((string) $sel['value']),
        'css' => $crawler->filter((string) $sel['selector']),
        default => throw new InvalidArgumentException("Unknown form selector: {$sel['by']}"),
    };

    $initialValues = array_key_exists('initial_values', $case) ? $case['initial_values'] : null;
    $methodOverride = array_key_exists('method', $case) ? ($case['method'] === null ? null : (string) $case['method']) : null;
    $form = $target->form($initialValues, $methodOverride);

    foreach ($case['actions'] ?? [] as $action) {
        $op = (string) $action['op'];
        match ($op) {
            'disable_validation' => $form->disableValidation(),
            'set_values' => $form->setValues($action['values']),
            'set_field' => $form[(string) $action['name']] = $action['value'],
            'select' => getChoiceField($form, (string) $action['name'])->select($action['value']),
            'select_by_text' => getChoiceField($form, (string) $action['name'])->selectByText($action['text']),
            'tick' => getChoiceField($form, (string) $action['name'])->tick(),
            'untick' => getChoiceField($form, (string) $action['name'])->untick(),
            'remove' => $form->remove((string) $action['name']),
            'set_file_path' => getFileField($form, (string) $action['name'])->setFilePath((string) $action['path']),
            'set_file_error' => getFileField($form, (string) $action['name'])->setErrorCode((int) $action['code']),
            'upload_missing' => getFileField($form, (string) $action['name'])->upload((string) $action['path']),
            default => throw new InvalidArgumentException("Unknown form action: $op"),
        };
    }

    $checks = [];
    foreach ($case['checks'] ?? [] as $check) {
        $key = (string) $check['key'];
        $op = (string) $check['op'];
        $name = (string) $check['name'];
        $checks[$key] = match ($op) {
            'has' => $form->has($name),
            'is_disabled' => getSingleField($form, $name)->isDisabled(),
            'has_value' => getSingleField($form, $name)->hasValue(),
            'get_value' => getSingleField($form, $name)->getValue(),
            'label_text' => ($lbl = getSingleField($form, $name)->getLabel()) !== null ? trim($lbl->textContent) : null,
            'field_type' => getChoiceField($form, $name)->getType(),
            'is_multiple' => getChoiceField($form, $name)->isMultiple(),
            'available_options' => getChoiceField($form, $name)->availableOptionValues(),
            default => throw new InvalidArgumentException("Unknown check op: $op"),
        };
    }

    $out = [
        'uri' => $form->getUri(),
        'method' => $form->getMethod(),
        'name' => $form->getName(),
        'values' => (object) $form->getValues(),
        'php_values' => normalizePhpMap($form->getPhpValues()),
        'files' => (object) $form->getFiles(),
        'php_files' => normalizePhpMap($form->getPhpFiles()),
    ];
    if ($checks !== []) {
        $out['checks'] = $checks;
    }

    return $out;
}

function getSingleField(Form $form, string $name): FormField
{
    $field = $form->get($name);
    if (!$field instanceof FormField) {
        throw new InvalidArgumentException("Field '$name' is compound, not a single FormField.");
    }

    return $field;
}

function getChoiceField(Form $form, string $name): ChoiceFormField
{
    $field = getSingleField($form, $name);
    if (!$field instanceof ChoiceFormField) {
        throw new InvalidArgumentException("Field '$name' is not a ChoiceFormField.");
    }

    return $field;
}

function getFileField(Form $form, string $name): FileFormField
{
    $field = getSingleField($form, $name);
    if (!$field instanceof FileFormField) {
        throw new InvalidArgumentException("Field '$name' is not a FileFormField.");
    }

    return $field;
}

/** @param array<mixed> $arr */
function normalizePhpMap(array $arr): mixed
{
    if ($arr === []) {
        return (object) [];
    }
    if (array_is_list($arr)) {
        return array_map(static fn ($v) => is_array($v) ? normalizePhpMap($v) : $v, $arr);
    }
    $out = [];
    foreach ($arr as $k => $v) {
        $out[(string) $k] = is_array($v) ? normalizePhpMap($v) : $v;
    }

    return $out;
}
