//! HTML to Markdown (IX-4).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::time::{Duration, Instant};

use cm_fetch::{html_to_markdown, html_to_markdown_at};

fn check(html: &str, markdown: &str) {
    assert_eq!(html_to_markdown(html), markdown, "{html}");
}

#[test]
fn ix4_headings_and_paragraphs() {
    check(
        "<h1>Title</h1><p>One\n  two&nbsp;three &amp; &lt;four&gt;</p><h3>Sub <em>head</em></h3>text",
        "# Title\n\nOne two three & <four>\n\n### Sub head\n\ntext",
    );
    check("<div>a</div><div>b<br>c</div>", "a\n\nb\nc");
    check("just text", "just text");
    check("", "");
}

#[test]
fn ix4_the_page_title_stands_in_for_a_missing_h1() {
    check("<title> My\n page </title><p>x</p>", "# My page\n\nx");
    check("<title>Site</title><h1>Real</h1><p>x</p>", "# Real\n\nx");
    check(
        "<title>Site</title><h1><svg><title>Logo</title></svg></h1><p>x</p>",
        "# Site\n\nx",
    );
}

#[test]
fn ix4_nested_lists() {
    check(
        "<p>Do:</p><ul><li>a<ol start=3><li>b</li><li><p>c</p><p>d</p></li></ol></li><li>e</li></ul><p>end</p>",
        "Do:\n\n- a\n  3. b\n  4. c\n\n     d\n- e\n\nend",
    );
    // Without end tags.
    check("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>", "- a\n- b\n  - c\n- d");
    check(
        "<dl><dt>key<dd>value<dt>k2<dd>v2</dl>",
        "key\n: value\n\nk2\n: v2",
    );
}

#[test]
fn ix4_links() {
    let page = r#"<p><a href="/a?b=1#c">A <b>b</b></a> <a href="x(y).html">p</a> <a href="javascript:go()">run</a>
        <a href="https://e.test/">https://e.test/</a></p>"#;
    assert_eq!(
        html_to_markdown_at(page, "https://example.com/docs/index.html"),
        "[A b](https://example.com/a?b=1#c) [p](<https://example.com/docs/x(y).html>) run https://e.test/"
    );
    // Without a known address, links stay as they are. `<base>` gives one.
    check("<a href='/a'>x</a>", "[x](/a)");
    check(
        "<base href='https://b.test/d/'><a href='a'>x</a>",
        "[x](https://b.test/d/a)",
    );
    // The sign after a heading is not content.
    check("<h2>Use<a class=headerlink href='#use'>¶</a></h2>", "## Use");
    // A card: one link around several blocks.
    check(
        "<a href=/c><h3>Card</h3><p>About</p></a><p>z</p>",
        "### [Card](/c)\n\nAbout\n\nz",
    );
    check("<a href=/i><img src=i.png alt='Logo'></a>", "[Logo](/i)");
}

#[test]
fn ix4_code() {
    check(
        "<pre><code class=\"hljs language-rust\">\nfn  main() {\n    &amp;x;\n}\n</code></pre>",
        "```rust\nfn  main() {\n    &x;\n}\n```",
    );
    check(
        "<div class='highlight highlight-source-shell'><pre>a <span>b</span><br>```</pre></div>",
        "````shell\na b\n```\n````",
    );
    check(
        "Call <code>f(<a href=/T>T</a>)</code> or <kbd>a`b</kbd>.",
        "Call `f(T)` or ``a`b``.",
    );
    check(
        "<ul><li>x<pre>a\nb</pre></li></ul>",
        "- x\n\n  ```\n  a\n  b\n  ```",
    );
}

#[test]
fn ix4_text_does_not_turn_into_markdown_structure() {
    check(
        "<p># no heading<br>``` no fence</p>",
        "\\# no heading\n\\``` no fence",
    );
}

#[test]
fn ix4_tables() {
    check(
        "<table><thead><tr><th>Name<th>Use</thead><tbody><tr><td>a|b<td>one<br>two<tr><td><code>c</code><td><ul><li>x<li>y</ul></table>",
        "| Name | Use |\n| --- | --- |\n| a\\|b | one two |\n| `c` | - x - y |",
    );
    // Covered cells stay empty, so later cells keep their column.
    check(
        "<table><tr><th>k<th>a<th>b<tr><td rowspan=2>1<td>2<td>3<tr><td>4<td>5<tr><td colspan=2>6<td>7</table>",
        "| k | a | b |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n|  | 4 | 5 |\n| 6 |  | 7 |",
    );
    check(
        "<table><tr><th>a<th>b<tr><td>1<td rowspan=2>2<tr><td>3<tr><td>4<td>5</table>",
        "| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 |\n| 4 | 5 |",
    );
    // Layout tables become blocks.
    check(
        "<table><tr><td><h2>Left</h2><td><pre>code</pre></table>",
        "## Left\n\n```\ncode\n```",
    );
    check("<table role=presentation><tr><td>a<td>b</table>", "a\n\nb");
    // In a list, the table is indented with its item.
    check(
        "<ol><li>t<table><tr><td>a<td>b</table></li></ol>",
        "1. t\n\n   | a | b |\n   | --- | --- |",
    );
}

#[test]
fn ix4_quotes() {
    check(
        "<blockquote><p>a</p><ul><li>b</ul></blockquote>c",
        "> a\n>\n> - b\n\nc",
    );
}

#[test]
fn ix4_drops_scripts_chrome_and_hidden_parts() {
    check(
        "<header><a href=/>Home</a></header><nav><ul><li>Menu</ul></nav>\
         <script>if (a < b) document.write('<p>no</p>')</script><style>p{}</style><noscript>js</noscript>\
         <main><article><header><h1>Kept</h1></header><p>Body<span hidden>no</span>\
         <span style='color:red; DISPLAY : none'>no</span><i aria-hidden=true>no</i></p></article>\
         <div role=search>no</div><button>Copy</button></main><footer>(c)</footer>",
        "# Kept\n\nBody",
    );
    // Same-named elements inside a hidden one.
    check("<div hidden><div>a</div>b</div>c", "c");
    // A heading may hold its text in a button.
    check("<h3><button>Question</button></h3>", "### Question");
    // Hiding the body until a script has run does not hide the page.
    check("<body style='display:none'><p>x</p>", "x");
}

#[test]
fn ix4_a_page_that_is_only_chrome_is_kept() {
    check("<nav><p>All of the text</p>", "All of the text");
}

#[test]
fn ix4_broken_html_never_panics() {
    for html in [
        "<",
        "</",
        "<!",
        "<!--",
        "<a",
        "<a href",
        "<a href='",
        "</a></p></li></td></table>",
        "&#xfffffff;",
        "&",
        "<td>x<tr>y<li>z",
        "<table><table><td><table></table>",
        "<h1><h2><h3>x",
        "<pre><pre>x",
        "<pre><table><tr>x</pre>y",
        "<code><a href=x><code>y</a></code>",
        "<a href=1><code>x</a>y</code>",
        "<a href=1>x<p>y<a href=2>z",
        "<li><li></ul><ul></li>x",
        "<title>",
        "<script>",
        "<plaintext>x</p>",
        "<ul><td>a</ul><li>b",
        "\0<\0>\0",
        "<h1><table><td></h1>x",
        "<svg><p>x</svg>y",
        "<b><p></b>x</p>",
        "<ol start=-1><li>x",
        "<ol start=99999999999999999999><li>x",
    ] {
        html_to_markdown(html);
    }
    // Every cut of a page, and random tag soup.
    let page = include_str!("page.html");
    for (end, _) in page.char_indices() {
        html_to_markdown(page.get(..end).unwrap());
    }
    let tags = [
        "a",
        "b",
        "p",
        "li",
        "ul",
        "ol",
        "table",
        "tr",
        "td",
        "th",
        "thead",
        "caption",
        "h1",
        "h2",
        "pre",
        "code",
        "div",
        "span",
        "nav",
        "header",
        "blockquote",
        "dl",
        "dt",
        "dd",
        "title",
        "svg",
        "button",
        "main",
    ];
    let mut random = Random(7);
    for _ in 0..3_000 {
        let mut html = String::new();
        for _ in 0..random.below(40) {
            let tag = tags[random.below(tags.len())];
            let piece = match random.below(8) {
                0..=2 => format!("<{tag}>"),
                3 | 4 => format!("</{tag}>"),
                5 => format!("<{tag} hidden>"),
                6 => format!("<{tag} href='/é' rowspan=3 colspan=2>"),
                _ => "wörd `x` ".to_owned(),
            };
            html.push_str(&piece);
        }
        let text = html_to_markdown(&html);
        assert!(!text.contains("\n\n\n"), "{html}\n{text}");
    }
}

#[test]
fn ix4_hostile_input_takes_linear_time() {
    let n = 20_000;
    let cases = [
        "<div>".repeat(n),
        "<ul><li>x".repeat(n),
        "<blockquote>x".repeat(n),
        "<table><tr><td>x".repeat(n),
        "<b>x".repeat(n) + &"</i>".repeat(n),
        "<span>".repeat(n) + "<div>" + &"</span>".repeat(n),
        "<div><table><td>".to_owned() + &"<span>".repeat(n) + &"</div>".repeat(n),
        "<a href=x>y".repeat(n),
        "<a href=x><p>y".repeat(n),
        "<code>x".repeat(n),
        "<h1>x".repeat(n),
        "<p>x".repeat(n),
        "<x-y".repeat(n),
        "<!--".repeat(n),
        "&amp".repeat(n),
        "`".repeat(n) + "<pre>" + &"`".repeat(n),
        format!(
            "<table><tr>{}</tr>{}",
            "<td rowspan=99999 colspan=999>x".repeat(n),
            "<tr><td>y".repeat(n)
        ),
        (0..n).fold(String::new(), |s, i| s + "<t" + &i.to_string() + ">"),
        format!("<p {}>x", "a=b ".repeat(n)),
        format!("<p {}>x", "hidden ".repeat(n)),
    ];
    for html in cases {
        let start = Instant::now();
        let text = html_to_markdown(&html);
        let took = start.elapsed();
        let sample: String = html.chars().take(40).collect();
        assert!(took < Duration::from_secs(2), "{sample}: {took:?}");
        assert!(text.len() <= html.len() * 40 + 100, "{sample}: {} B", text.len());
    }
}

#[test]
fn ix4_a_whole_page() {
    assert_eq!(
        html_to_markdown_at(include_str!("page.html"), "https://docs.example.com/guide/"),
        include_str!("page.md").trim_end()
    );
}

/// SplitMix64, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % n as u64).unwrap()
    }
}
