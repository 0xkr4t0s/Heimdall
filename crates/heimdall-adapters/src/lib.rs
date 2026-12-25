//! The adapter catalogue (card R27, docs/02 §5.1): the one list of compiled-in adapters.
//!
//! Port of `Registry.discover()` (`backend/heimdall/adapters/registry.py`), which imported every
//! sub-package of `heimdall.adapters` that exported `ADAPTER`. Rust has no import-time discovery, so
//! the list is written out here, and this is the only crate that depends on adapter crates. The
//! worker, the API and the eval take their adapters from it; `heimdall-jobs` and `heimdall-agent`
//! are handed the [`Registry`] as a value.
//!
//! # Adding an adapter (the adapter card's one wiring line)
//!
//! An adapter crate `adapters/heimdall-adapter-<area>-<source>/` exports `pub fn adapter()`, which
//! returns its type implementing [`Adapter`]. Its card adds two things here and nothing else:
//!
//! 1. the dependency in `Cargo.toml`: `heimdall-adapter-demo-echo.workspace = true` (and the path
//!    entry in the root `Cargo.toml`, `heimdall-adapter-demo-echo = { path = "adapters/…" }`);
//! 2. one line in [`catalogue!`] below: `demo_echo => heimdall_adapter_demo_echo,`.
//!
//! The name on the left is the adapter's name (`adapter.toml` `name`); the crate is then reachable as
//! `heimdall_adapters::demo_echo`, and the tests check that the two agree and that the adapter is one
//! the Python reference has. Lines are kept in name order; two cards that add lines at once keep both.
//!
//! An adapter written in Rust first, which Python never had, also gets a line in
//! [`WITHOUT_REFERENCE`]. The tests that compare the catalogue with what Python recorded run on
//! [`reference_registry`], which leaves those out.

use std::sync::Arc;

pub use heimdall_adapter_sdk::registry::DuplicateAdapter;
use heimdall_adapter_sdk::{Adapter, DynAdapter, Registry};

/// Writes the re-exports, [`adapters`] and [`ADAPTER_NAMES`] from one `name => crate` list. Where a
/// crate holds a second adapter, it names that one's module (`crate::module`).
macro_rules! catalogue {
    ($($name:ident => $($krate:ident)::+),* $(,)?) => {
        $(
            #[doc = concat!("The `", stringify!($name), "` adapter crate.")]
            pub use $($krate)::+ as $name;
        )*

        /// The names of the compiled-in adapters, in catalogue order.
        pub const ADAPTER_NAMES: &[&str] = &[$(stringify!($name)),*];

        /// Every compiled-in adapter, in catalogue order: what `Registry.discover()` found.
        pub fn adapters() -> Vec<Arc<dyn DynAdapter>> {
            vec![$(erase($name::adapter())),*]
        }
    };
}

catalogue! {
    // One line per adapter card, in name order.
    ai_columns => heimdall_adapter_ai_columns,
    ai_extract => heimdall_adapter_ai_extract,
    ai_geolocate => heimdall_adapter_ai_geolocate,
    ai_investigate => heimdall_adapter_ai_investigate,
    ai_scene_change => heimdall_adapter_ai_scene_change,
    ai_suggest => heimdall_adapter_ai_suggest,
    ai_summary => heimdall_adapter_ai_summary,
    browser_warmup => heimdall_adapter_browser_warmup,
    capture_channel => heimdall_adapter_capture_channel,
    capture_onion => heimdall_adapter_capture_page::onion,
    capture_page => heimdall_adapter_capture_page,
    demo_echo => heimdall_adapter_demo_echo,
    demo_geolocate => heimdall_adapter_demo_geolocate,
    fact_google => heimdall_adapter_fact_google,
    geo_adsb_archive => heimdall_adapter_geo_adsb_archive,
    geo_cdse => heimdall_adapter_geo_cdse,
    geo_chronolocate => heimdall_adapter_geo_weather::chronolocate,
    geo_compare => heimdall_adapter_geo_compare,
    geo_embed => heimdall_adapter_geo_embed,
    geo_firms => heimdall_adapter_geo_firms,
    geo_gdelt => heimdall_adapter_geo_gdelt,
    geo_gfw => heimdall_adapter_geo_gfw,
    geo_nominatim => heimdall_adapter_geo_nominatim,
    geo_opensky => heimdall_adapter_geo_opensky,
    geo_overpass => heimdall_adapter_geo_overpass,
    geo_overture => heimdall_adapter_geo_overture,
    geo_satellite_history => heimdall_adapter_geo_cdse::history,
    geo_streetlevel => heimdall_adapter_geo_streetlevel,
    geo_streetview => heimdall_adapter_geo_streetview,
    geo_suncalc => heimdall_adapter_geo_suncalc,
    geo_terrain => heimdall_adapter_geo_terrain,
    geo_tiles => heimdall_adapter_geo_tiles,
    geo_weather => heimdall_adapter_geo_weather,
    inv_avatar => heimdall_adapter_inv_avatar,
    inv_company => heimdall_adapter_inv_company,
    inv_email => heimdall_adapter_inv_email,
    inv_phone => heimdall_adapter_inv_phone,
    inv_plate => heimdall_adapter_inv_plate,
    inv_username => heimdall_adapter_inv_username,
    media_c2pa => heimdall_adapter_media_c2pa,
    media_crop => heimdall_adapter_media_crop,
    media_forensics => heimdall_adapter_media_forensics,
    media_ingest => heimdall_adapter_media_ingest,
    media_keyframes => heimdall_adapter_media_keyframes,
    media_metadata => heimdall_adapter_media_metadata,
    media_ocr => heimdall_adapter_media_ocr,
    media_thumbs => heimdall_adapter_media_thumbs,
    media_transcribe => heimdall_adapter_media_transcribe,
    media_transcribe_language => heimdall_adapter_media_transcribe::language,
    media_watch => heimdall_adapter_media_watch,
    revimg_google_lens => heimdall_adapter_revimg_google_lens,
    revimg_yandex => heimdall_adapter_revimg_yandex,
    ti_ahmia => heimdall_adapter_ti_ahmia,
    ti_censys => heimdall_adapter_ti_censys,
    ti_crtsh => heimdall_adapter_ti_crtsh,
    ti_dns => heimdall_adapter_ti_dns,
    ti_hibp => heimdall_adapter_ti_hibp,
    ti_ip_enrich => heimdall_adapter_ti_ip_enrich,
    ti_pdns_virustotal => heimdall_adapter_ti_pdns_virustotal,
    ti_rdap => heimdall_adapter_ti_rdap,
    ti_urlscan => heimdall_adapter_ti_urlscan,
    web_search => heimdall_adapter_web_search,
}

/// The adapters Python never had: cards built in Rust after the port (docs/09). One name per line, in
/// name order.
pub const WITHOUT_REFERENCE: &[&str] = &[
    "ai_columns",                // Q1c
    "ai_geolocate",              // MG.7b
    "ai_investigate",            // U1d
    "ai_scene_change",           // Q10a
    "capture_channel",           // W3.8
    "capture_onion",             // W2.16
    "fact_google",               // W1.6
    "geo_adsb_archive",          // Q5c
    "geo_cdse",                  // W1.8
    "geo_chronolocate",          // W1.3
    "geo_compare",               // W1.9
    "geo_embed",                 // W1.11
    "geo_firms",                 // Q5a
    "geo_gdelt",                 // W3.6
    "geo_gfw",                   // Q5b
    "geo_opensky",               // W3.3
    "geo_overture",              // U3
    "geo_satellite_history",     // W1.9
    "geo_streetlevel",           // MG.5c
    "geo_weather",               // W1.3
    "inv_avatar",                // W2.7
    "inv_company",               // W2.10
    "inv_email",                 // W2.8
    "inv_phone",                 // W2.9
    "inv_plate",                 // W2.17
    "media_c2pa",                // W1.5
    "media_forensics",           // W1.7
    "media_transcribe_language", // AI-019
    "media_watch",               // MV-020
    "ti_ahmia",                  // W2.16
    "ti_censys",                 // W2.14
    "ti_hibp",                   // W2.15
    "ti_ip_enrich",              // W2.14
    "ti_pdns_virustotal",        // W2.14
    "ti_urlscan",                // W2.15
];

/// An adapter as the registry, API and runner hold it.
pub fn erase<A: Adapter>(adapter: A) -> Arc<dyn DynAdapter> {
    Arc::new(adapter)
}

/// `Registry.discover(environ)`: the registry over every compiled-in adapter, with each adapter's
/// config read from `environ` (name–value pairs, as `std::env::vars()` gives them). Two adapters with
/// one name are refused, as in Python; the catalogue's tests make sure that can't reach `main`.
pub fn registry(environ: &[(String, String)]) -> Result<Registry, DuplicateAdapter> {
    Registry::new(adapters(), environ)
}

/// The registry without the adapters Python never had ([`WITHOUT_REFERENCE`]): what the tests compare
/// with the reference's recordings.
pub fn reference_registry(environ: &[(String, String)]) -> Result<Registry, DuplicateAdapter> {
    let ported = |a: &Arc<dyn DynAdapter>| !WITHOUT_REFERENCE.contains(&a.meta().name.as_str());
    Registry::new(adapters().into_iter().filter(ported).collect(), environ)
}

/// `Registry.discover()`: the registry over this process's environment.
pub fn registry_from_env() -> Result<Registry, DuplicateAdapter> {
    Registry::from_env(adapters())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn core012_the_catalogue_builds_a_registry_without_duplicates() {
        let registry = registry(&[]).unwrap();
        assert_eq!(registry.len(), ADAPTER_NAMES.len());
        assert_eq!(adapters().len(), ADAPTER_NAMES.len());
        assert!(registry_from_env().is_ok());
    }

    #[test]
    fn core012_the_reference_registry_leaves_out_what_python_never_had() {
        let reference = reference_registry(&[]).unwrap();
        assert_eq!(reference.len() + WITHOUT_REFERENCE.len(), ADAPTER_NAMES.len());
        assert!(WITHOUT_REFERENCE.iter().all(|name| ADAPTER_NAMES.contains(name)));
        assert!(WITHOUT_REFERENCE.is_sorted());
    }

    #[test]
    fn core012_each_adapter_is_re_exported_under_its_own_name() {
        let names: Vec<String> = adapters().iter().map(|a| a.meta().name.clone()).collect();
        assert_eq!(names, ADAPTER_NAMES);
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "catalogue lines are kept in name order");
    }

    #[test]
    fn core012_adapters_without_a_reference_are_in_the_catalogue_once_and_in_order() {
        assert!(WITHOUT_REFERENCE.iter().all(|name| ADAPTER_NAMES.contains(name)));
        assert!(WITHOUT_REFERENCE.is_sorted_by(|a, b| a < b));
        let reference = reference_registry(&[]).unwrap();
        assert_eq!(reference.len() + WITHOUT_REFERENCE.len(), ADAPTER_NAMES.len());
    }

    /// `geo_compare` reads what `geo_cdse` recorded with a picture; an adapter crate can't use another.
    #[test]
    fn geo005_a_comparison_knows_the_pictures_geo_cdse_draws() {
        assert_eq!(geo_compare::PICTURE_OP, geo_cdse::render::RENDER_OP);
    }

    /// `ai_scene_change` reads the same pictures.
    #[test]
    fn geo031_a_scene_change_knows_the_pictures_geo_cdse_draws() {
        assert_eq!(ai_scene_change::picture::PICTURE_OP, geo_cdse::render::RENDER_OP);
    }

    /// The macro itself, over two stand-in adapter crates, since `main` holds none yet.
    mod with_two_adapters {
        use std::sync::{Arc, LazyLock};

        use async_trait::async_trait;
        use heimdall_adapter_sdk::case_kit::CaseInput;
        use heimdall_adapter_sdk::{
            Adapter, AdapterError, AdapterMeta, DynAdapter, Registry, RunContext, RunSummary,
        };

        use super::super::{DuplicateAdapter, erase};

        fn meta(name: &str) -> AdapterMeta {
            AdapterMeta::from_toml(&format!(
                "name = \"{name}\"\nversion = \"1.0.0\"\nkind = \"api\"\ntitle = \"{name}\"\n\
                 source_key = \"demo\"\n[config]\nprefix = \"echo\"\napi_key = \"default\"\n"
            ))
            .unwrap()
        }

        pub struct Stand(&'static LazyLock<AdapterMeta>);

        #[async_trait]
        impl Adapter for Stand {
            type Input = CaseInput;

            fn meta(&self) -> &AdapterMeta {
                self.0
            }

            async fn run(
                &self,
                _ctx: &dyn RunContext,
                _input: CaseInput,
            ) -> Result<RunSummary, AdapterError> {
                Ok(RunSummary::default())
            }
        }

        static ALPHA: LazyLock<AdapterMeta> = LazyLock::new(|| meta("demo_alpha"));
        static BETA: LazyLock<AdapterMeta> = LazyLock::new(|| meta("demo_beta"));

        pub mod heimdall_adapter_demo_alpha {
            pub fn adapter() -> super::Stand {
                super::Stand(&super::ALPHA)
            }
        }

        pub mod heimdall_adapter_demo_beta {
            pub fn adapter() -> super::Stand {
                super::Stand(&super::BETA)
            }
        }

        catalogue! {
            demo_alpha => heimdall_adapter_demo_alpha,
            demo_beta => heimdall_adapter_demo_beta,
        }

        #[test]
        fn core012_the_list_names_reexports_and_registers_each_adapter() {
            assert_eq!(ADAPTER_NAMES, ["demo_alpha", "demo_beta"]);
            assert_eq!(Adapter::meta(&demo_beta::adapter()).name, "demo_beta");
            let environ = [("HEIMDALL_ADAPTER__DEMO_BETA__PREFIX".to_owned(), "beta".to_owned())];
            let registry = Registry::new(adapters(), &environ).unwrap();
            let names: Vec<&str> = registry.iter().map(|r| r.name()).collect();
            assert_eq!(names, ["demo_alpha", "demo_beta"]);
            assert_eq!(registry.get("demo_alpha").unwrap().config["prefix"], "echo");
            assert_eq!(registry.get("demo_beta").unwrap().config["prefix"], "beta");
        }

        #[test]
        fn core012_two_adapters_with_one_name_are_refused() {
            let twice: Vec<Arc<dyn DynAdapter>> =
                vec![erase(demo_alpha::adapter()), erase(demo_alpha::adapter())];
            let error = Registry::new(twice, &[]).unwrap_err();
            assert_eq!(error, DuplicateAdapter("demo_alpha".to_owned()));
            assert_eq!(error.to_string(), "duplicate adapter name demo_alpha");
        }
    }
}
