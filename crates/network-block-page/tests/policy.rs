//! Real-content boundary tests: every case goes through the public API only.

use vantyr_network_block_page::{
    canonicalize, validate_canonical, CanonicalSnippet, SnippetError, MAX_SNIPPET_BYTES,
};

fn clean(source: &str) -> CanonicalSnippet {
    canonicalize(source)
        .unwrap_or_else(|error| panic!("canonicalize failed with {error:?} for: {source}"))
}

const FORBIDDEN_IN_OUTPUT: &[&str] = &[
    "<script",
    "<style",
    "<svg",
    "<math",
    "<form",
    "<input",
    "<button",
    "<textarea",
    "<select",
    "<option",
    "<iframe",
    "<object",
    "<embed",
    "<base",
    "<link",
    "<meta",
    "<template",
    "<noscript",
    "<portal",
    "href=",
    "src=",
    "style=",
    "class=",
    "id=",
    "onload=",
    "onerror=",
    "onclick=",
    "onmouseover=",
    "formaction=",
    "javascript:",
    "data:",
    "url(",
    "http://",
    "https://",
];

#[test]
fn ordinary_semantic_tags_are_retained_and_text_is_a_fixed_point() {
    let source = concat!(
        "<h1>Internet safety</h1><h2>What happened</h2><h3>Details</h3>",
        "<h4>More</h4><h5>Still more</h5><h6>Last heading</h6>",
        "<p>This page is <strong>blocked</strong> and <em>checked</em>.</p>",
        "<section><div><ul><li>First</li><li>Second</li></ul>",
        "<ol><li>Third</li></ol></div></section>",
        "<article><blockquote>Quoted <code>code</code> and <pre>preformatted</pre>",
        " and <b>bold</b> <i>italic</i> <span>span</span>.</blockquote></article>",
    );
    let canonical = clean(source);

    for tag in [
        "<h1>",
        "<h2>",
        "<h3>",
        "<h4>",
        "<h5>",
        "<h6>",
        "<p>",
        "<strong>",
        "<em>",
        "<section>",
        "<div>",
        "<ul>",
        "<li>",
        "<ol>",
        "<article>",
        "<blockquote>",
        "<code>",
        "<pre>",
        "<b>",
        "<i>",
        "<span>",
    ] {
        assert!(
            canonical.as_str().contains(tag),
            "expected {tag} in {}",
            canonical.as_str()
        );
    }
    assert!(canonical.as_str().contains("blocked"));
    for marker in FORBIDDEN_IN_OUTPUT {
        assert!(
            !canonical.as_str().contains(marker),
            "forbidden {marker} in {}",
            canonical.as_str()
        );
    }
    assert_eq!(validate_canonical(canonical.as_str()), Ok(()));
    assert_eq!(clean(canonical.as_str()), canonical);
    assert_eq!(canonical.clone().into_string(), canonical.as_str());
}

#[test]
fn malicious_corpus_is_neutralized_without_losing_safe_text() {
    let corpus: &[&str] = &[
        "<script>alert('x')</script><p>Safe text</p>",
        "<svg onload=alert(1)><script>alert(2)</script><text>bad</text></svg><p>Safe</p>",
        "<math><mtext><script>alert(1)</script></mtext></math><p>Safe</p>",
        "<img src=https://example.test/x.png onerror=alert(1) alt=x><p>Safe</p>",
        "<a href=javascript:alert(1) onclick=alert(2)>Link label</a><p>Safe</p>",
        "<form action=https://example.test><input name=q><button>Submit</button>\
         <textarea>t</textarea><select><option>o</option></select></form><p>Safe</p>",
        "<base href=https://example.test/><link rel=stylesheet href=x.css>\
         <meta http-equiv=refresh content='0;url=https://example.test'>\
         <iframe src=x></iframe><embed src=y><object data=z></object><p>Safe</p>",
        "<style>body{background:url(https://example.test/x)}</style><p>Safe</p>",
        "<p style='color:red;background:url(https://example.test/x)' class=secret id=target \
         lang=en title=hint onmouseover=alert(1)>Safe</p>",
        "<ol start=5><li>Item</li></ol><p data-x=1 hidden>Safe</p>",
        "<template><p>Hidden</p></template><noscript><p>Hidden too</p></noscript>\
         <portal><p>Hidden three</p></portal><p>Safe</p>",
        "<p>Tom &amp; Jerry &lt;tag&gt; &quot;quoted&quot; &#38; ok</p>",
        "<p>Привет 世界 café naïve</p>",
        "<p>Safe&nbsp;text</p>",
        "<custom-element data-x=1>Safe</custom-element><p>Safe</p>",
    ];

    for (index, source) in corpus.iter().enumerate() {
        let canonical = clean(source);
        let output = canonical.as_str();
        assert!(
            output.chars().any(char::is_alphanumeric),
            "case {index} collapsed to no visible text: {output}"
        );
        for marker in FORBIDDEN_IN_OUTPUT {
            assert!(
                !output.contains(marker),
                "case {index} leaked {marker}: {output}"
            );
        }
        assert_eq!(
            canonicalize(output).unwrap_or_else(|error| panic!("case {index}: {error:?}")),
            canonical,
            "case {index} is not a fixed point"
        );
        assert_eq!(
            validate_canonical(output),
            Ok(()),
            "case {index} rejected its own canonical output"
        );
    }
}

#[test]
fn blank_or_fully_removed_content_is_rejected() {
    for source in [
        "",
        "   \t\n",
        "<script>alert(1)</script>",
        "<svg><script>x</script></svg>",
        "<style>body{color:red}</style>",
        "<template><p>hidden</p></template>",
        "<!-- comment only -->",
    ] {
        assert_eq!(
            canonicalize(source),
            Err(SnippetError::Empty),
            "expected Empty for {source:?}"
        );
    }
}

#[test]
fn source_byte_cap_is_exact_and_counts_utf8_bytes() {
    let at_cap = "a".repeat(MAX_SNIPPET_BYTES);
    assert_eq!(clean(&at_cap).as_str(), at_cap);

    let over_cap = "a".repeat(MAX_SNIPPET_BYTES + 1);
    assert_eq!(canonicalize(&over_cap), Err(SnippetError::SourceTooLarge));

    let multibyte_at_cap = "é".repeat(MAX_SNIPPET_BYTES / 2);
    assert_eq!(multibyte_at_cap.len(), MAX_SNIPPET_BYTES);
    assert_eq!(clean(&multibyte_at_cap).as_str(), multibyte_at_cap);

    let multibyte_over_cap = "é".repeat(MAX_SNIPPET_BYTES / 2 + 1);
    assert_eq!(multibyte_over_cap.len(), MAX_SNIPPET_BYTES + 2);
    assert_eq!(
        canonicalize(&multibyte_over_cap),
        Err(SnippetError::SourceTooLarge)
    );
}

#[test]
fn escaped_expansion_is_counted_against_the_canonical_cap() {
    let source = format!("a{}", "&".repeat(1000));
    assert!(source.len() <= MAX_SNIPPET_BYTES);
    assert_eq!(canonicalize(&source), Err(SnippetError::CanonicalTooLarge));
}

#[test]
fn stored_bytes_must_match_the_canonical_policy_exactly() {
    let canonical = clean("<p>Safe <strong>text</strong></p>");
    assert_eq!(validate_canonical(canonical.as_str()), Ok(()));

    for non_canonical in [
        "&#38; ok",
        "<p style=color:red>Safe</p>",
        "<p>unclosed",
        "<script>x</script><p>Safe</p>",
    ] {
        assert_eq!(
            validate_canonical(non_canonical),
            Err(SnippetError::NotCanonical),
            "expected NotCanonical for {non_canonical:?}"
        );
    }
    assert_eq!(
        validate_canonical(&"a".repeat(MAX_SNIPPET_BYTES + 1)),
        Err(SnippetError::SourceTooLarge)
    );
    assert_eq!(validate_canonical("!!!"), Ok(()));
}

#[test]
fn errors_are_fixed_categories_without_input_payload() {
    let marker = "UNIQUE_INPUT_MARKER_9F3A";
    let oversized_source = format!("{}{}", marker, "a".repeat(MAX_SNIPPET_BYTES));
    let source_error = canonicalize(&oversized_source).unwrap_err();
    assert_eq!(source_error, SnippetError::SourceTooLarge);
    assert!(!format!("{source_error} {source_error:?}").contains(marker));

    let expanding = format!("{}{}", marker, "&".repeat(MAX_SNIPPET_BYTES - marker.len()));
    assert_eq!(expanding.len(), MAX_SNIPPET_BYTES);
    let canonical_error = canonicalize(&expanding).unwrap_err();
    assert_eq!(canonical_error, SnippetError::CanonicalTooLarge);
    assert!(!format!("{canonical_error} {canonical_error:?}").contains(marker));

    let non_canonical = format!("<p style=color:red>{marker}</p>");
    let shape_error = validate_canonical(&non_canonical).unwrap_err();
    assert_eq!(shape_error, SnippetError::NotCanonical);
    assert!(!format!("{shape_error} {shape_error:?}").contains(marker));

    assert_eq!(
        canonicalize("  ").unwrap_err().to_string(),
        "snippet is empty"
    );
    assert_eq!(
        canonicalize("a").unwrap().as_str(),
        "a",
        "plain text must survive"
    );
}

#[test]
fn punctuation_and_emoji_do_not_need_letters_or_an_entity_parser() {
    for source in ["!!!", "🚫", "&nbsp;!!!", "<p>🚫</p>", "&#65;"] {
        let canonical = clean(source);
        assert_eq!(validate_canonical(canonical.as_str()), Ok(()));
    }
    assert_eq!(clean("&#65;").as_str(), "A");
}
