//! The watches name fields the adapters really write (CORE-008): each one reads a result of its
//! adapter's own type.
#![allow(clippy::unwrap_used)]

use heimdall_adapters::{
    capture_channel, fact_google, geo_cdse, inv_username, ti_crtsh, ti_dns, ti_rdap, web_search,
};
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
        "geo_cdse" => serde_json::to_value(geo_cdse::SentinelScene {
            id: "S2B_MSIL2A_20261114T221809_N0511_R129_T01KFS_20261114T234512".into(),
            collection: geo_cdse::scene::Collection::Sentinel2,
            platform: Some("sentinel-2b".into()),
            acquired_at: Some("2026-11-14T22:18:09.024Z".into()),
            cloud_cover: Some(4.0),
            coverage: Some(1.0),
            bbox: None,
            geometry: Value::Null,
            orbit_state: None,
            relative_orbit: None,
            grid: None,
            instrument_mode: None,
            polarizations: Vec::new(),
            url: "https://stac.example/items/S2B".into(),
            tile_url: None,
        }),
        "inv_username" => serde_json::to_value(inv_username::parse::AccountHit::new(
            "GitHub",
            "someone",
            "https://github.com/someone",
            inv_username::parse::Tool::Maigret,
            "someone",
            0,
        )),
        "ti_crtsh" => serde_json::to_value(ti_crtsh::CtListing {
            crtsh_id: 9001,
            url: "https://crt.sh/?id=9001".into(),
            issuer: Some("C=US, O=Let's Encrypt, CN=R11".into()),
            serial: Some("0a".into()),
            subject: Some("example.com".into()),
            names: vec!["example.com".into(), "www.example.com".into()],
            not_before: Some(time::macros::datetime!(2026-09-20 8:31:22)),
            not_after: None,
            entry_timestamp: None,
            evidence_sha256: "e".into(),
        }),
        "ti_dns" => serde_json::to_value(ti_dns::DnsRecordSet {
            domain: "example.com".into(),
            rrtype: "MX".into(),
            values: vec!["10 mail.example.com".into()],
            evidence_sha256: "e".into(),
        }),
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
        for field in w.key.iter().chain(w.watched).chain(&w.url).chain(&w.dated).chain(&w.media) {
            assert!(result.get(field).is_some(), "{} results have no {field}", w.adapter);
        }
        let found = w.read(&result).unwrap();
        assert!(!found.title.is_empty(), "{}", w.adapter);
        assert_eq!(found.url.is_some(), w.url.is_some(), "{}", w.adapter);
        assert_eq!(found.dated.is_some(), w.dated.is_some(), "{}", w.adapter);
        assert_eq!(!found.media.is_empty(), w.media.is_some(), "{}", w.adapter);
    }
}

/// A switch the adapter ignored would leave the monitor without results, and so without alerts.
#[test]
fn ti006_every_adapter_takes_its_switches_and_unused_fields_are_in_its_form() {
    let registry = heimdall_adapters::registry(&[]).unwrap();
    for w in WATCHES {
        let adapter = &registry.get(w.adapter).unwrap().adapter;
        let schema = adapter.input_schema();
        for field in w.unused {
            assert!(schema["properties"].get(field).is_some(), "{} has no {field}", w.adapter);
        }
        for switch in w.switches {
            // The fields of every adapter with a switch; each ignores the ones it doesn't know.
            let input = json!({"domain": "example.com", "bbox": [1, 2, 3, 4], *switch: true});
            let read = adapter.validate_input(&input).unwrap();
            assert_eq!(adapter.dump_input(&read).unwrap()[switch], true, "{} drops {switch}", w.adapter);
            assert!(schema["properties"].get(switch).is_none(), "{} shows {switch}", w.adapter);
        }
    }
}

#[test]
fn core008_titles_say_what_was_found() {
    let title = |adapter: &str| {
        let w = WATCHES.iter().find(|w| w.adapter == adapter).unwrap();
        w.read(&result_of(adapter)).unwrap().title
    };
    assert_eq!(title("fact_google"), "The claim, checked");
    assert_eq!(title("geo_cdse"), "Sentinel-2B on 2026-11-14 at 22:18 UTC");
    assert_eq!(title("inv_username"), "someone on GitHub");
    assert_eq!(title("ti_crtsh"), "example.com, www.example.com, from Let's Encrypt");
    assert_eq!(title("ti_dns"), "MX records of example.com");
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
