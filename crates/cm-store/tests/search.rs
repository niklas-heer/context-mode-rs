//! SE-1 to SE-11, IX-2, IX-3, through the `Store` trait.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::unwrap_used
)]

mod common;

use cm_core::consts::{OUTPUT_CAP, SNIPPET_MAX, SYNC_INDEX_MAX};
use cm_core::store::{EventKind, Filter, Format, NewSource, Scope};
use common::{Home, at, event, events, in_worktree, labels, markdown, named, put, scope, search, text};

#[test]
fn se1_scopes_limit_what_is_found() {
    let home = Home::new();
    let store = home.store();
    let here = home.ctx("a");
    let other_session = home.ctx("b");
    let other_tree = in_worktree(&home.ctx("c"), "/work/two");
    put(store.as_ref(), &here, text("one", "needle here"));
    put(store.as_ref(), &other_session, text("two", "needle there"));
    put(store.as_ref(), &other_tree, text("three", "needle elsewhere"));
    let count = |s| {
        let page = store.search(&here, "needle", &scope(s), 0, 10).unwrap();
        assert_eq!(page.searched as usize, page.hits.len());
        page.hits.len()
    };
    assert_eq!(count(Scope::Session), 1);
    assert_eq!(count(Scope::Worktree), 2);
    assert_eq!(count(Scope::Project), 3);
}

#[test]
fn se2_nearer_rows_come_first_and_titles_weigh_more() {
    let home = Home::new();
    let store = home.store();
    let me = home.ctx("me");
    let far = in_worktree(&home.ctx("far"), "/work/two");
    put(
        store.as_ref(),
        &at(&far, 9_000),
        text("far", "deploy deploy deploy"),
    );
    put(
        store.as_ref(),
        &at(&home.ctx("near"), 8_000),
        text("near", "deploy deploy"),
    );
    put(
        store.as_ref(),
        &at(&me, 10),
        text("mine", "a long line where deploy is only one word of many"),
    );
    let page = store
        .search(&me, "deploy", &scope(Scope::Project), 0, 10)
        .unwrap();
    assert_eq!(labels(&page), ["mine", "near", "far"]);

    let home = Home::new();
    let store = home.store();
    put(
        store.as_ref(),
        &me,
        markdown(
            "doc",
            "# Other\n\nrelease release notes\n\n# Release\n\nnothing else here\n",
        ),
    );
    let page = store
        .search(&me, "release", &scope(Scope::Session), 0, 10)
        .unwrap();
    assert_eq!(page.hits[0].title, "Release");
    assert_eq!(page.hits[1].title, "Other");
}

#[test]
fn se2_recency_is_fused_except_in_session_scope() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    // The same words, so BM25 is equal and only the time differs.
    put(store.as_ref(), &at(&ctx, 1), text("old", "cache miss one"));
    put(store.as_ref(), &at(&ctx, 2), text("new", "cache miss two"));
    assert_eq!(labels(&search(store.as_ref(), &ctx, "cache")), ["new", "old"]);
    let page = store
        .search(&ctx, "cache", &scope(Scope::Session), 0, 10)
        .unwrap();
    assert_eq!(labels(&page), ["old", "new"], "equal scores keep insertion order");
}

#[test]
fn se2_a_new_row_with_one_common_word_does_not_beat_the_real_match() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &at(&ctx, 1),
        text("answer", "the parser rejects nested quotes in the config file"),
    );
    for i in 0..20 {
        let body = format!("file number {i} was written to the output directory without any problem");
        put(
            store.as_ref(),
            &at(&ctx, 10 + i),
            text(&format!("noise {i}"), &body),
        );
    }
    let page = search(store.as_ref(), &ctx, "parser nested quotes file");
    assert_eq!(page.hits[0].label, "answer");
}

#[test]
fn se3_identifiers_and_paths_match_by_substring() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &ctx,
        text(
            "log",
            "error in crates/cm-store/src/handle_request_inner.rs line 5",
        ),
    );
    put(
        store.as_ref(),
        &ctx,
        text("camel", "calls getUserProfileById twice"),
    );
    for query in [
        "store/src/handle_req",
        "handle_request_inner.rs",
        "request_inn",
        "cm-sto",
    ] {
        let page = search(store.as_ref(), &ctx, query);
        assert_eq!(labels(&page), ["log"], "{query}");
        assert_eq!(page.corrected, []);
    }
    for query in ["getUserProfile", "UserProfileBy", "userprofile"] {
        assert_eq!(labels(&search(store.as_ref(), &ctx, query)), ["camel"], "{query}");
    }
}

#[test]
fn se3_a_typo_finds_the_whole_word() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &ctx,
        text("a", "Authentication failed for user nobody"),
    );
    put(store.as_ref(), &ctx, text("b", "the tests are green"));
    let page = search(store.as_ref(), &ctx, "authentiction");
    assert_eq!(labels(&page), ["a"]);
    assert_eq!(
        page.corrected,
        [("authentiction".to_owned(), "authentication".to_owned())]
    );
    // One edit for a short word, two for eight letters or more.
    assert_eq!(search(store.as_ref(), &ctx, "tetss").hits.len(), 1);
    assert_eq!(search(store.as_ref(), &ctx, "autentiction").hits.len(), 1);
    assert_eq!(search(store.as_ref(), &ctx, "grxxn").hits.len(), 0);
    // A word that matches is not corrected, and an unknown word does not spoil the others.
    let page = search(store.as_ref(), &ctx, "green zzzzzzzz");
    assert_eq!(labels(&page), ["b"]);
    assert_eq!(page.corrected, []);
}

#[test]
fn se3_typos_are_corrected_only_to_words_in_scope_and_never_to_purged_ones() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let other = home.ctx("other");
    put(store.as_ref(), &other, text("theirs", "kubernetes"));
    let gone = put(store.as_ref(), &ctx, text("mine", "kubernetic"));
    let page = store
        .search(&ctx, "kubernetiz", &scope(Scope::Session), 0, 5)
        .unwrap();
    assert_eq!(page.corrected[0].1, "kubernetic");
    store.purge(&ctx, cm_core::store::Purge::Source(gone.id)).unwrap();
    let page = store
        .search(&ctx, "kubernetiz", &scope(Scope::Session), 0, 5)
        .unwrap();
    assert!(page.corrected.is_empty() && page.hits.is_empty());
    let page = search(store.as_ref(), &ctx, "kubernetiz");
    assert_eq!(page.corrected[0].1, "kubernetes");
}

#[test]
fn queries_never_reach_the_engine_as_syntax() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &ctx,
        text("a", "alpha title: beta NOT gamma (a == b) \"quoted\""),
    );
    for query in [
        "\"",
        "\"\"\"",
        "alpha AND",
        "NOT",
        "NEAR(alpha beta, 2)",
        "title:alpha",
        "alpha*",
        "^alpha",
        "a + b",
        "(",
        ")(",
        "{title}: x",
        "alpha OR OR",
        "'; DROP TABLE sources; --",
        "\0",
        "alpha\0beta",
        "-alpha",
        "==",
        "= =",
        "\\",
        "%_",
        "\u{202e}",
        "",
        "   ",
    ] {
        store.search(&ctx, query, &Filter::default(), 0, 5).unwrap();
        store.search_events(&ctx, query, Scope::Project, &[], 5).unwrap();
        store.search(&ctx, query, &named("decision"), 0, 5).unwrap();
        store.excerpt(&[], query, 100).unwrap();
    }
    assert_eq!(search(store.as_ref(), &ctx, "NOT gamma").hits.len(), 1);
    assert_eq!(search(store.as_ref(), &ctx, "title:").hits.len(), 1);
    assert_eq!(search(store.as_ref(), &ctx, "\"quoted").hits.len(), 1);
    assert_eq!(search(store.as_ref(), &ctx, "").hits.len(), 0);
    assert_eq!(search(store.as_ref(), &ctx, "").searched, 1);
}

#[test]
fn se4_snippets_are_small_centred_and_whole() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let filler = "überall nur Füllwörter ohne Bedeutung\n".repeat(30);
    put(
        store.as_ref(),
        &ctx,
        text(
            "plain",
            &format!("{filler}here is the Schlüsselwort now\n{filler}"),
        ),
    );
    let hits = search(store.as_ref(), &ctx, "Schlüsselwort").hits;
    let snippet = &hits[0].snippet;
    assert!(
        snippet.len() <= SNIPPET_MAX && snippet.len() > SNIPPET_MAX / 2,
        "{}",
        snippet.len()
    );
    let at = snippet.find("Schlüsselwort").unwrap();
    assert!((200..600).contains(&at), "match at {at}");

    let code = format!(
        "```rust\nfn special_marker() {{\n{}}}\n```\n",
        "    step();\n".repeat(40)
    );
    assert!(code.len() < SNIPPET_MAX);
    put(
        store.as_ref(),
        &ctx,
        markdown("fence", &format!("# T\n{filler}{code}{filler}")),
    );
    let hits = search(store.as_ref(), &ctx, "special_marker").hits;
    assert!(hits[0].snippet.contains(code.trim_end()), "{}", hits[0].snippet);
    assert!(hits[0].snippet.len() <= SNIPPET_MAX);

    let line = format!("{}middle{}", "ж".repeat(900), "ж".repeat(900));
    put(
        store.as_ref(),
        &ctx,
        text(
            "long line",
            &format!("{} {}", "é ".repeat(400), line.replace("middle", " middle ")),
        ),
    );
    let hits = search(store.as_ref(), &ctx, "middle").hits;
    assert!(hits[0].snippet.contains("middle") && hits[0].snippet.len() <= SNIPPET_MAX);
}

#[test]
fn se5_hits_carry_stable_ids_and_pages_do_not_overlap() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    for i in 0..13 {
        put(
            store.as_ref(),
            &at(&ctx, i),
            text(
                &format!("n{i}"),
                &format!("shared word {}", "x ".repeat(i as usize)),
            ),
        );
    }
    let all: Vec<i64> = search(store.as_ref(), &ctx, "shared")
        .hits
        .iter()
        .map(|h| h.chunk)
        .collect();
    assert_eq!(all.len(), 13);
    let mut paged = Vec::new();
    for offset in (0..).step_by(5) {
        let page = store
            .search(&ctx, "shared", &Filter::default(), offset, 5)
            .unwrap();
        paged.extend(page.hits.iter().map(|h| h.chunk));
        if !page.more {
            break;
        }
    }
    assert_eq!(paged, all);
    let past = store
        .search(&ctx, "shared", &Filter::default(), u64::MAX, 5)
        .unwrap();
    assert_eq!(past.hits, []);
}

#[test]
fn se5_the_same_text_in_two_sources_is_one_hit() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &at(&home.ctx("other"), 5),
        text("copy", "identical content"),
    );
    put(store.as_ref(), &at(&ctx, 1), text("mine", "identical content"));
    let page = search(store.as_ref(), &ctx, "identical");
    assert_eq!(labels(&page), ["mine"]);
    assert_eq!(page.searched, 2);
}

#[test]
fn se6_no_hits_still_count_the_sources() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let page = search(store.as_ref(), &ctx, "anything");
    assert_eq!((page.hits.len(), page.searched, page.more), (0, 0, false));
    put(store.as_ref(), &ctx, text("a", "one"));
    put(store.as_ref(), &ctx, text("b", "two"));
    assert_eq!(search(store.as_ref(), &ctx, "anything").searched, 2);
    assert_eq!(
        store
            .search(&ctx, "anything", &named("a"), 0, 5)
            .unwrap()
            .searched,
        1
    );
}

#[test]
fn se9_decisions_and_prompts_are_searched_by_their_reserved_names() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let batch = events(vec![
        event(EventKind::Prompt, "", "please use postgres for the database"),
        event(
            EventKind::Decision,
            "Which database?",
            "use sqlite for the database",
        ),
        event(EventKind::Command, "psql", "database started"),
        event(
            EventKind::Question,
            "Which database?",
            "[\"postgres\", \"sqlite\"]",
        ),
    ]);
    store.commit(&ctx, batch).unwrap();
    put(store.as_ref(), &ctx, text("decision", "my own database text"));

    let find = |name: &str| store.search(&ctx, "database", &named(name), 0, 5).unwrap();
    let page = find("decision");
    assert_eq!(labels(&page), ["decision"]);
    assert_eq!(page.searched, 1);
    assert!(page.hits[0].source.is_none() && page.hits[0].snippet.contains("sqlite"));
    assert_eq!(labels(&find("prompt")), ["prompt"]);
    assert_eq!(labels(&find("decision (user)")), ["decision (user)"]);
    assert_eq!(
        labels(&search(store.as_ref(), &ctx, "database")),
        ["decision (user)"]
    );

    let kinds = |kinds: &[EventKind]| {
        let found = store
            .search_events(&ctx, "database", Scope::Session, kinds, 9)
            .unwrap();
        let mut found: Vec<_> = found.into_iter().map(|e| e.kind.as_str()).collect();
        found.sort_unstable();
        found
    };
    assert_eq!(
        kinds(&[]),
        ["command", "decision", "prompt"],
        "questions are never shown"
    );
    assert_eq!(kinds(&[EventKind::Command]), ["command"]);
    assert_eq!(
        store
            .search_events(&home.ctx("x"), "database", Scope::Session, &[], 9)
            .unwrap(),
        []
    );
}

#[test]
fn se10_pages_joined_equal_the_stored_text() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let alphabet = ["a", "é", "用", "😀", "\n", " ", "\0", "\r\n", "ё"];
    let mut rng = common::Rng(7);
    let body: String = (0..60_000).map(|_| *rng.pick(&alphabet)).collect();
    let id = put(store.as_ref(), &ctx, text("exact", &body)).id;
    for max in [1, 2, 3, 4, 5, 777, OUTPUT_CAP, usize::MAX] {
        let mut joined = String::new();
        // Tiny pages over a part only, to stay fast.
        let until = if max < 100 { 2_000 } else { body.len() };
        let mut offset = 0;
        while offset < until as u64 {
            let page = store.read(&ctx, id, offset, max).unwrap();
            assert!(page.text.len() <= max.max(4) && !page.text.is_empty());
            assert_eq!((page.offset, page.total), (offset, body.len() as u64));
            joined.push_str(&page.text);
            offset = page.next_offset().unwrap_or(u64::MAX);
        }
        assert!(body.starts_with(&joined) && joined.len() >= until, "max {max}");
    }
    let end = store.read(&ctx, id, body.len() as u64, 100).unwrap();
    assert_eq!((end.text.as_str(), end.next_offset()), ("", None));
    assert!(store.read(&ctx, id, body.len() as u64 + 1, 100).is_err());
    assert!(store.read(&ctx, id, u64::MAX, 100).is_err());
    let inside = body.find('用').unwrap() as u64 + 1;
    let e = store.read(&ctx, id, inside, 100).unwrap_err();
    assert_eq!(e.code.as_str(), "INVALID_ARGS");
}

#[test]
fn se11_accents_cyrillic_and_cjk() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(store.as_ref(), &ctx, text("fr", "Le café est fermé à Orléans"));
    put(
        store.as_ref(),
        &ctx,
        text("ru", "Ошибка авторизации пользователя"),
    );
    put(
        store.as_ref(),
        &ctx,
        text("zh", "系统检测到用户认证失败，请重试。错误代码abc"),
    );
    put(
        store.as_ref(),
        &ctx,
        text("ja", "データベースの接続に失敗しました"),
    );
    put(
        store.as_ref(),
        &ctx,
        text("ko", "데이터베이스를 연결할 수 없습니다"),
    );
    for (query, want) in [
        ("cafe", "fr"),
        ("CAFÉ", "fr"),
        ("orleans", "fr"),
        ("ошибка", "ru"),
        ("авторизации", "ru"),
        ("авторизацыи", "ru"),
        ("认证", "zh"),
        ("失败", "zh"),
        ("用户认证失败", "zh"),
        ("试", "zh"),
        ("检", "zh"),
        ("代码abc", "zh"),
        ("如何配置用户", "zh"),
        ("接続", "ja"),
        ("データベース", "ja"),
        ("연결", "ko"),
        ("데이터베이스", "ko"),
    ] {
        let page = search(store.as_ref(), &ctx, query);
        assert_eq!(page.hits.first().map(|h| h.label.as_str()), Some(want), "{query}");
    }
    assert!(
        search(store.as_ref(), &ctx, "证用").hits.is_empty(),
        "pairs must be neighbours"
    );
    store
        .commit(&ctx, events(vec![event(EventKind::Prompt, "", "请修复用户认证")]))
        .unwrap();
    assert_eq!(
        store
            .search_events(&ctx, "认证", Scope::Session, &[], 5)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn titles_name_the_place_in_the_source() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let body = "# Guide\n\n## Setup\n\nrun the wizard\n\n## Use\n\ncall the spell\n";
    put(store.as_ref(), &ctx, markdown("md", body));
    let json = format!(
        "{{\"deps\": {{\"a\": \"{}\", \"b\": \"wand\"}}, \"z\": 1}}",
        "v".repeat(3_000)
    );
    put(
        store.as_ref(),
        &ctx,
        NewSource {
            format: Format::Json,
            ..text("json", &json)
        },
    );
    put(
        store.as_ref(),
        &ctx,
        text("txt", "\n\n  first line of it\nthen a potion\n"),
    );
    let title = |q: &str| search(store.as_ref(), &ctx, q).hits[0].title.clone();
    assert_eq!(title("spell"), "Guide > Use");
    assert_eq!(title("wand"), "$.deps.b");
    assert_eq!(title("potion"), "first line of it");
    let hit = search(store.as_ref(), &ctx, "spell").hits.remove(0);
    let page = store.read(&ctx, hit.source.unwrap(), hit.offset, 6).unwrap();
    assert_eq!(page.text, "## Use");
}

#[test]
fn large_texts_wait_and_the_first_reader_indexes_them() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let mut corpus = common::Corpus::new(3, 2_000);
    let big = format!(
        "{} hidden_treasure {}",
        corpus.text(1_500_000),
        corpus.text(1_500_000)
    );
    let stored = put(store.as_ref(), &ctx, text("big", &big));
    assert!(stored.pending && stored.chunks == 0);
    assert_eq!(store.health(false).unwrap().pending, 1);

    // The excerpt does not need the index (hook path).
    assert!(
        store
            .excerpt(&[stored.id], "hidden_treasure", 256)
            .unwrap()
            .contains("hidden_treasure")
    );
    assert_eq!(store.health(false).unwrap().pending, 1);

    // Partial progress survives.
    let left = store.index_pending(100_000).unwrap();
    assert!(
        left < big.len() as u64 && left > big.len() as u64 - 200_000,
        "{left}"
    );
    let page = search(home.reopened().as_ref(), &ctx, "hidden_treasure");
    assert_eq!(labels(&page), ["big"]);
    assert_eq!(store.index_pending(0).unwrap(), 0);

    // Asked for at once, in several transactions.
    let more = corpus.text(SYNC_INDEX_MAX * 20);
    let now = put(
        store.as_ref(),
        &ctx,
        NewSource {
            index_now: true,
            ..text("now", &more)
        },
    );
    assert!(!now.pending && now.chunks > 10);

    // Another text out of scope stays waiting.
    let elsewhere = in_worktree(&home.ctx("z"), "/work/two");
    put(
        store.as_ref(),
        &elsewhere,
        text("far", &corpus.text(SYNC_INDEX_MAX + 1)),
    );
    search(store.as_ref(), &ctx, "anything");
    assert_eq!(store.health(false).unwrap().pending, 1);
}

#[test]
fn a_cancelled_call_stops_indexing_and_keeps_the_text() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    put(
        store.as_ref(),
        &ctx,
        text("big", &common::Corpus::new(4, 500).text(200_000)),
    );
    let cancelled = home.ctx("s");
    cancelled.cancel.cancel();
    let e = store
        .search(&cancelled, "word", &Filter::default(), 0, 5)
        .unwrap_err();
    assert_eq!(e.code.as_str(), "CANCELLED");
    assert_eq!(store.health(false).unwrap().pending, 1);
    search(store.as_ref(), &ctx, "word");
    assert_eq!(store.health(false).unwrap().pending, 0);
}

#[test]
fn texts_over_the_trigram_limit_are_still_found_by_words() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let line = "INFO request served from cache in 12 ms by worker seven\n";
    let body = format!(
        "{}failed in src/net/special_case.rs\n{}",
        line.repeat(80_000),
        line.repeat(80_000)
    );
    assert!(body.len() > cm_core::consts::TRIGRAM_MAX);
    put(store.as_ref(), &ctx, text("huge", &body));
    for query in ["src/net/special_case.rs", "special_case", "failde"] {
        let hits = search(store.as_ref(), &ctx, query).hits;
        assert!(hits[0].snippet.contains("special_case"), "{query}");
    }
}

#[test]
fn excerpts_are_whole_chunks_in_reading_order() {
    let home = Home::new();
    let store = home.store();
    let ctx = home.ctx("s");
    let part = |name: &str| format!("## {name}\n\n{}\n\n", format!("{name} facts. ").repeat(20));
    let body: String = ["apples", "pears", "plums", "grapes"]
        .iter()
        .map(|n| part(n))
        .collect();
    let id = put(store.as_ref(), &ctx, markdown("fruit", &body)).id;
    let both = store.excerpt(&[id], "grapes apples", 900).unwrap();
    assert_eq!(both, format!("{}{}", part("apples"), part("grapes")));
    // A chunk that does not fit is not cut; a first one that does not fit gives a snippet.
    let one = store.excerpt(&[id], "plums", 400).unwrap();
    assert_eq!(one, part("plums"));
    let small = store.excerpt(&[id], "plums", 100).unwrap();
    assert!(small.len() <= 100 && small.contains("plums"), "{small}");
    // Without a query, or when nothing fits, the start of the text.
    for query in ["", "bananas"] {
        assert!(store.excerpt(&[id], query, 700).unwrap().starts_with("## apples"));
    }
    assert_eq!(store.excerpt(&[], "x", 100).unwrap(), "");
}
