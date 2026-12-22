//! The watches name fields the adapters really write (CORE-008): each one reads a result of its
//! adapter's own type.
#![allow(clippy::unwrap_used)]

use heimdall_adapters::{capture_channel, fact_google, inv_username, ti_rdap, web_search};
use heimdall_monitors::watch::WATCHES;
use serde_json::{Value, json};

/// A result as the adapter emits it.
fn result_of(adapter: &str) -> Value {
    match adapter {
        "capture_channel" => serde_json::to_value(capture_channel::ChannelPost {
            key: "https://t.me/harbour/7".into(),
            url: Some("https://t.me/harbour/7".into()),
            title: "A ship".into(),
            media: vec![capture_channel::PostMedia {
                sha256: Some("m".into()),
                ..capture_channel::PostMedia::at("image", "https://cdn.example/7.jpg")
            }],
            ..capture_channel::ChannelPost::default()
        }),
        "fact_google" => serde_json::to_value(fact_google::FactCheckHit {
            engine: "google_fact_check".into(),
            query: "q".into(),
            source_sha256: None,
            rank: 1,
            url: "https://facts.example/a?utm=1".into(),
            canonical_url: "https://facts.example/a".into(),
            title: Some("The claim, checked".into()),
            site_name: None,
            publisher: None,
            publisher_site: None,
            rating: Some("False".into()),
            claim: Some("A claim".into()),
            claimant: None,
            claim_date: None,
            review_date: None,
            language: None,
            evidence_sha256: Some("e".into()),
        }),
        "inv_username" => serde_json::to_value(inv_username::parse::AccountHit::new(
            "GitHub",
            "someone",
            "https://github.com/someone",
            inv_username::parse::Tool::Maigret,
            "someone",
            0,
        )),
        "ti_rdap" => serde_json::to_value(ti_rdap::RdapDomain {
            ldh_name: "example.com".into(),
            source_url: "https://rdap.example/domain/example.com".into(),
            nameservers: vec!["ns2.example".into(), "ns1.example".into()],
            ..ti_rdap::RdapDomain::default()
        }),
        "web_search" => serde_json::to_value(web_search::WebSearchHit {
            engine: "duckduckgo".into(),
            query: "q".into(),
            rank: 1,
            url: "https://a.example/".into(),
            canonical_url: "https://a.example/".into(),
            title: None,
            snippet: None,
            site_name: None,
            evidence_sha256: Some("e".into()),
        }),
        other => panic!("add a result of {other} here"),
    }
    .unwrap()
}

#[test]
fn core008_every_watch_reads_its_adapters_results() {
    let registry = heimdall_adapters::registry(&[]).unwrap();
    for w in WATCHES {
        assert!(registry.get(w.adapter).is_some(), "no adapter {}", w.adapter);
        let result = result_of(w.adapter);
        for field in w.key.iter().chain(w.watched).chain(&w.url) {
            assert!(result.get(field).is_some(), "{} results have no {field}", w.adapter);
        }
        let found = w.read(&result).unwrap();
        assert!(!found.title.is_empty(), "{}", w.adapter);
        assert_eq!(found.url.is_some(), w.url.is_some(), "{}", w.adapter);
        assert_eq!(!found.media.is_empty(), w.media.is_some(), "{}", w.adapter);
    }
}

#[test]
fn core008_titles_say_what_was_found() {
    let title = |adapter: &str| {
        let w = WATCHES.iter().find(|w| w.adapter == adapter).unwrap();
        w.read(&result_of(adapter)).unwrap().title
    };
    assert_eq!(title("fact_google"), "The claim, checked");
    assert_eq!(title("inv_username"), "someone on GitHub");
    assert_eq!(title("ti_rdap"), "example.com");
    // Without a title, its address.
    assert_eq!(title("web_search"), "https://a.example/");
}

#[test]
fn core008_only_the_watched_fields_are_kept() {
    let w = WATCHES.iter().find(|w| w.adapter == "ti_rdap").unwrap();
    let found = w.read(&result_of("ti_rdap")).unwrap();
    assert_eq!(found.watched["nameservers"], json!(["ns1.example", "ns2.example"]));
    assert!(!found.watched.contains_key("changed_at"));
}
