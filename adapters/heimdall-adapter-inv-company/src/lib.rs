//! `inv_company` (INV-005, card W2.10): a company, its officers, its owners and its subsidiaries from
//! three registers: Companies House (the UK's; needs a key), GLEIF (every company with an LEI, and who
//! consolidates whose accounts; no key) and OpenCorporates (other countries' registers; needs a key).
//!
//! An LEI or a register number opens that company. A name is searched for, and companies of exactly
//! that name are opened; the other results are only listed, because a similar name is no evidence of
//! anything. What one register says leads to the next: a UK company's number in its LEI record opens it
//! at Companies House, and the other way round.
//!
//! A register that fails doesn't take the others' answers with it. The first result, [`CompanyLookup`],
//! says what each one did, so a silent register is never read as "no such company".

pub mod companies_house;
pub mod gleif;
pub mod graph;
pub mod input;
pub mod names;
pub mod opencorporates;
pub mod record;

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use async_trait::async_trait;
use base64::Engine;
use heimdall_adapter_sdk::osm_kit::{OsmRequest, request};
use heimdall_adapter_sdk::reqwest::Method;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, ErrorClass, RunContext, RunSummary, cancelled,
    emit_result, is_cancelled, pystr,
};
use heimdall_core::evidence::EvidenceRef;
use serde_json::Value;
use url::Url;

pub use input::{CompanyInput, Lookup};
pub use record::{CompanyCandidate, CompanyLookup, CompanyRecord, Source, SourceState};

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
const COMPANIES_HOUSE_KEY: &str = "HEIMDALL_ADAPTER__INV_COMPANY__COMPANIES_HOUSE_API_KEY";
const OPENCORPORATES_TOKEN: &str = "HEIMDALL_ADAPTER__INV_COMPANY__OPENCORPORATES_API_TOKEN";

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_company's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvCompany {
    InvCompany
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InvCompany;

fn config_str<'a>(ctx: &'a dyn RunContext, key: &str) -> Option<&'a str> {
    ctx.config().get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// A positive whole number of `[config]`; an environment override is text.
fn config_count(ctx: &dyn RunContext, key: &str) -> Result<usize, AdapterError> {
    match ctx.config().get(key) {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
    .and_then(|n| usize::try_from(n).ok())
    .filter(|n| *n > 0)
    .ok_or_else(|| AdapterError::not_configured(format!("inv_company: {key} must be a positive number")))
}

/// A company to open: what is known of it so far.
#[derive(Debug, Clone, Default)]
struct Target {
    lei: Option<String>,
    jurisdiction: Option<String>,
    number: Option<String>,
    /// The LEI record, when a search gave it, as the answer has it.
    gleif: Option<(CompanyRecord, Value)>,
}

/// A search result, and the company behind it.
struct Hit {
    candidate: CompanyCandidate,
    target: Target,
}

/// One lookup: what was asked, what came back and what failed.
struct Run<'a> {
    ctx: &'a dyn RunContext,
    input: &'a CompanyInput,
    evidence: HashMap<String, EvidenceRef>,
    records: Vec<CompanyRecord>,
    failures: HashMap<Source, AdapterError>,
    asked: BTreeSet<Source>,
    /// Registers whose search or lookup gave a company.
    found: BTreeSet<Source>,
    /// LEI records read, for parents that two companies share.
    leis: HashMap<String, CompanyRecord>,
    /// How far GLEIF's results for a name were read, when not to the end.
    cut: Option<String>,
    captured: i64,
}

type Pairs = Vec<(String, String)>;

fn pairs<const N: usize>(items: [(&str, String); N]) -> Pairs {
    items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

impl<'a> Run<'a> {
    fn new(ctx: &'a dyn RunContext, input: &'a CompanyInput) -> Self {
        Self {
            ctx,
            input,
            evidence: HashMap::new(),
            records: Vec::new(),
            failures: HashMap::new(),
            asked: BTreeSet::new(),
            found: BTreeSet::new(),
            leis: HashMap::new(),
            cut: None,
            captured: 0,
        }
    }

    fn key(&self, source: Source) -> Option<&'a str> {
        match source {
            Source::CompaniesHouse => config_str(self.ctx, "companies_house_api_key"),
            Source::Gleif => Some(""),
            Source::OpenCorporates => config_str(self.ctx, "opencorporates_api_token"),
        }
    }

    /// Whether to ask: its key is set, and it hasn't failed in this run.
    fn usable(&self, source: Source) -> bool {
        self.key(source).is_some() && !self.failures.contains_key(&source)
    }

    /// Keeps a register's error and goes on without it; a cancelled run stops.
    fn failed(&mut self, source: Source, error: AdapterError) -> Result<(), AdapterError> {
        if is_cancelled(&error) {
            return Err(error);
        }
        self.failures.entry(source).or_insert(error);
        Ok(())
    }

    fn url(&self, source: Source, path: &[&str]) -> Result<String, AdapterError> {
        let field = match source {
            Source::CompaniesHouse => "companies_house_endpoint",
            Source::Gleif => "gleif_endpoint",
            Source::OpenCorporates => "opencorporates_endpoint",
        };
        let bad = || AdapterError::not_configured(format!("inv_company: {field} is not a web address"));
        let mut url = Url::parse(config_str(self.ctx, field).ok_or_else(bad)?).map_err(|_| bad())?;
        url.path_segments_mut().map_err(|()| bad())?.pop_if_empty().extend(path);
        Ok(url.into())
    }

    /// One request. `None` when the register doesn't have the thing asked for (404); any other answer
    /// is captured, and its SHA-256 comes with it.
    async fn ask(
        &mut self,
        source: Source,
        path: &[&str],
        params: Pairs,
    ) -> Result<Option<(Value, String)>, AdapterError> {
        if self.ctx.cancelled().is_set() {
            return Err(cancelled());
        }
        let label = source.label();
        let key = self.key(source).unwrap_or_default();
        let (setting, headers) = match source {
            // Basic authentication with the key as the user and no password.
            Source::CompaniesHouse => {
                let user = base64::engine::general_purpose::STANDARD.encode(format!("{key}:"));
                (COMPANIES_HOUSE_KEY, pairs([("Authorization", format!("Basic {user}"))]))
            }
            Source::Gleif => ("", pairs([("Accept", "application/vnd.api+json".to_owned())])),
            Source::OpenCorporates => (OPENCORPORATES_TOKEN, pairs([("X-API-TOKEN", key.to_owned())])),
        };
        let mut req = OsmRequest::new(Method::GET, self.url(source, path)?, label);
        req.params = params;
        req.headers = headers;
        req.max_bytes = config_count(self.ctx, "max_bytes")?;
        self.asked.insert(source);
        let answer = request(self.ctx, &req).await.map_err(|e| match (e.class, source) {
            // OpenCorporates answers 403 for a used-up quota too, which a retry in a minute won't help.
            (ErrorClass::Blocked, Source::OpenCorporates) => AdapterError::not_configured(format!(
                "{} (the plan's daily or monthly calls are used up, or {setting} doesn't allow this)",
                e.message
            )),
            (ErrorClass::Blocked, Source::CompaniesHouse) => {
                AdapterError::not_configured(format!("{} (does {setting} allow this address?)", e.message))
            }
            _ => e,
        })?;
        match answer.status {
            200 => {}
            404 => return Ok(None),
            401 => return Err(AdapterError::not_configured(format!("{label} refused {setting}"))),
            status => return Err(AdapterError::parse_error(format!("{label}: HTTP {status}"))),
        }
        let parsed: Result<Value, _> = serde_json::from_slice(&answer.body);
        let options = CaptureOptions {
            mime: Some("application/json".to_owned()),
            source_url: Some(answer.url),
            original_name: Some(file_name(source, path)),
            ..CaptureOptions::default()
        };
        let kept = self.ctx.capture(answer.body.into(), options).await?;
        self.captured += 1;
        let sha = kept.sha256.to_string();
        self.evidence.insert(sha.clone(), kept);
        let value = parsed.map_err(|e| AdapterError::parse_error(format!("{label} answer: {e}")))?;
        Ok(Some((value, sha)))
    }

    // ---------- Companies House ----------

    async fn companies_house(&mut self, number: &str) -> Result<Option<CompanyRecord>, AdapterError> {
        let source = Source::CompaniesHouse;
        let Some((raw, sha)) = self.ask(source, &["company", number], Vec::new()).await? else {
            return Ok(None);
        };
        let mut record = companies_house::profile(&raw).map_err(|e| unreadable(source, &e))?;
        record.evidence_sha256 = Some(sha);
        // The company is there from here on; what its lists cost is noted, not lost.
        if let Err(e) = self.companies_house_people(number, &raw, &mut record).await {
            record.notes.push(format!("Not everyone could be read: {}", e.message));
            self.failed(source, e)?;
        }
        companies_house::join_owners_to_officers(&mut record);
        Ok(Some(record))
    }

    async fn companies_house_people(
        &mut self,
        number: &str,
        profile: &Value,
        record: &mut CompanyRecord,
    ) -> Result<(), AdapterError> {
        let source = Source::CompaniesHouse;
        let most = config_count(self.ctx, "max_officers")?;
        let page = |start: usize| {
            pairs([("items_per_page", companies_house::PAGE.to_string()), ("start_index", start.to_string())])
        };
        for (path, what) in [("officers", "officers"), ("persons-with-significant-control", "owners")] {
            let mut read = 0;
            while read < most {
                let Some((raw, sha)) = self.ask(source, &["company", number, path], page(read)).await? else {
                    break; // none on file
                };
                let listed = record::list(&raw, "items").count();
                let total = if path == "officers" {
                    let (officers, total) = companies_house::officers(&raw, number);
                    let cited = |o| record::Officer { evidence_sha256: Some(sha.clone()), ..o };
                    record.officers.extend(officers.into_iter().map(cited));
                    total
                } else {
                    let (owners, notes, total) = companies_house::owners(&raw, number);
                    let cited = |o| record::Owner { evidence_sha256: Some(sha.clone()), ..o };
                    record.owners.extend(owners.into_iter().map(cited));
                    record.notes.extend(notes);
                    total
                };
                read += listed;
                if listed == 0 || read >= total {
                    break;
                }
                if read >= most {
                    record.notes.push(format!("Only {read} of {total} {what} were read"));
                }
            }
        }
        let filed = "/links/persons_with_significant_control_statements";
        if profile.pointer(filed).is_some() {
            let path = ["company", number, "persons-with-significant-control-statements"];
            if let Some((raw, _)) = self.ask(source, &path, page(0)).await? {
                record.notes.extend(companies_house::statements(&raw));
            }
        }
        Ok(())
    }

    // ---------- GLEIF ----------

    /// The record of an LEI, with the raw one, which says what there is to ask about its parents.
    async fn lei_record(&mut self, lei: &str) -> Result<Option<(CompanyRecord, Value)>, AdapterError> {
        let Some((raw, sha)) = self.ask(Source::Gleif, &["lei-records", lei], Vec::new()).await? else {
            return Ok(None);
        };
        let data = raw.get("data").cloned().unwrap_or_default();
        let mut record = gleif::record(&data).map_err(|e| unreadable(Source::Gleif, &e))?;
        record.evidence_sha256 = Some(sha);
        self.leis.insert(lei.to_owned(), record.clone());
        Ok(Some((record, data)))
    }

    /// A page of the LEI records matching a filter, how many GLEIF gave on it and how many it has. In a
    /// filter's value a comma means "or".
    async fn lei_search(
        &mut self,
        mut params: Pairs,
        page: usize,
    ) -> Result<(Vec<(CompanyRecord, Value)>, usize, usize), AdapterError> {
        params.extend(pairs([("page[size]", gleif::PAGE.to_string()), ("page[number]", page.to_string())]));
        let Some((raw, sha)) = self.ask(Source::Gleif, &["lei-records"], params).await? else {
            return Ok((Vec::new(), 0, 0));
        };
        let items = raw.get("data").and_then(Value::as_array);
        let items = items.ok_or_else(|| unreadable(Source::Gleif, "no data list"))?;
        let total = raw.pointer("/meta/pagination/total").and_then(Value::as_u64);
        let total = total.and_then(|n| usize::try_from(n).ok()).unwrap_or(items.len());
        let records = items
            .iter()
            .filter_map(|item| {
                let mut record = gleif::record(item).ok()?;
                record.evidence_sha256 = Some(sha.clone());
                Some((record, item.clone()))
            })
            .collect();
        Ok((records, items.len(), total))
    }

    /// LEI records of companies with the words of a name in theirs, those of exactly this name first.
    /// GLEIF doesn't put the best match first (`BP P.L.C.` is 33rd of 616 for `BP`), so every page is
    /// read, up to `max_search_pages`.
    async fn lei_by_name(&mut self, name: &str) -> Result<Vec<(CompanyRecord, Value)>, AdapterError> {
        let words = names::without_form(name).replace(',', " ");
        let mut filter = pairs([("filter[entity.legalName]", pystr::collapse_space(&words))]);
        if let Some(place) = &self.input.jurisdiction {
            filter.push(("filter[entity.jurisdiction]".to_owned(), place.to_uppercase()));
        }
        let (mut same, mut rest) = (Vec::new(), Vec::new());
        let mut read = 0;
        for page in 1..=config_count(self.ctx, "max_search_pages")? {
            let (found, listed, total) = self.lei_search(filter.clone(), page).await?;
            read += listed;
            for (record, data) in found {
                // The filter `DE` also gives companies of Delaware, `US-DE`.
                if !self.input.jurisdiction.as_deref().is_none_or(|place| within(&record, place)) {
                    continue;
                }
                let list = if names::same_name(&record.name, name) { &mut same } else { &mut rest };
                list.push((record, data));
            }
            self.cut = (read < total)
                .then(|| format!("read {read} of the {total} companies with these words in their name"));
            if listed == 0 || self.cut.is_none() {
                break;
            }
        }
        same.append(&mut rest);
        same.truncate(usize::try_from(self.input.max_results).unwrap_or(1));
        Ok(same)
    }

    async fn lei_by_number(
        &mut self,
        jurisdiction: &str,
        number: &str,
    ) -> Result<Option<(CompanyRecord, Value)>, AdapterError> {
        // As given and without spaces: GLEIF has `HRB 6684` and `552100554`, and finds neither by the
        // other spelling.
        let given = number.replace(',', " ");
        let plain: String = given.chars().filter(|c| !c.is_whitespace()).collect();
        let either = if plain == given { given } else { format!("{given},{plain}") };
        let (found, ..) = self.lei_search(pairs([("filter[entity.registeredAs]", either)]), 1).await?;
        let mut same = found.into_iter().filter(|(record, _)| {
            record.jurisdiction.as_deref() == Some(jurisdiction)
                && record.number.as_deref().is_some_and(|n| record::same_number(n, number))
        });
        let first = same.next();
        // Two LEIs under one number: courts' or states' numbers. Neither is known to be the one meant.
        Ok(first.filter(|_| same.next().is_none()))
    }

    async fn gleif_family(&mut self, record: &mut CompanyRecord, data: &Value) -> Result<(), AdapterError> {
        let Some(lei) = record.lei.clone() else { return Ok(()) };
        for parent in [gleif::Parent::Direct, gleif::Parent::Ultimate] {
            let part = |end: &str| format!("{}-parent-{end}", parent.word());
            match gleif::reported(data, parent) {
                gleif::Reported::Nothing => {}
                gleif::Reported::Exception => {
                    let path = part("reporting-exception");
                    if let Some((raw, _)) =
                        self.ask(Source::Gleif, &["lei-records", &lei, &path], Vec::new()).await?
                    {
                        record.notes.extend(gleif::exception(&raw, parent));
                    }
                }
                gleif::Reported::Relationship => {
                    let path = part("relationship");
                    let answer = self.ask(Source::Gleif, &["lei-records", &lei, &path], Vec::new()).await?;
                    let Some((raw, sha)) = answer else { continue };
                    let (parent_lei, mut owner) =
                        gleif::relationship(&raw, &lei, parent).map_err(|e| unreadable(Source::Gleif, &e))?;
                    let known = match self.leis.get(&parent_lei) {
                        Some(known) => Some(known.clone()),
                        None => self.lei_record(&parent_lei).await?.map(|(record, _)| record),
                    };
                    owner.party = match known {
                        Some(known) => gleif::party(&known),
                        None => record::Party {
                            name: format!("LEI {parent_lei}"),
                            record: format!("lei:{parent_lei}"),
                            lei: Some(parent_lei),
                            ..record::Party::default()
                        },
                    };
                    owner.evidence_sha256 = Some(sha);
                    record.owners.push(owner);
                }
            }
        }
        if self.input.max_subsidiaries > 0 {
            let params = pairs([("page[size]", self.input.max_subsidiaries.to_string())]);
            let path = ["lei-records", &lei, "direct-children"];
            if let Some((raw, sha)) = self.ask(Source::Gleif, &path, params).await? {
                let (children, total) = gleif::records(&raw).map_err(|e| unreadable(Source::Gleif, &e))?;
                record.subsidiaries = children.iter().map(gleif::party).collect();
                record.subsidiaries_total = total;
                record.subsidiaries_evidence_sha256 = Some(sha);
            }
        }
        Ok(())
    }

    /// The LEI record of a target, by what is known of it.
    async fn gleif(&mut self, target: &mut Target) -> Result<Option<CompanyRecord>, AdapterError> {
        let found = match (target.gleif.take(), &target.lei, &target.jurisdiction, &target.number) {
            (Some(found), ..) => Some(found),
            (None, Some(lei), ..) => self.lei_record(&lei.clone()).await?,
            (None, None, Some(place), Some(number)) => {
                self.lei_by_number(&place.clone(), &number.clone()).await?
            }
            _ => None,
        };
        let Some((mut record, data)) = found else { return Ok(None) };
        target.lei = record.lei.clone();
        if target.number.is_none() {
            (target.jurisdiction, target.number) = (record.jurisdiction.clone(), record.number.clone());
        }
        if let Err(e) = self.gleif_family(&mut record, &data).await {
            record.notes.push(format!("Its parents and subsidiaries could not all be read: {}", e.message));
            self.failed(Source::Gleif, e)?;
        }
        Ok(Some(record))
    }

    // ---------- OpenCorporates ----------

    async fn opencorporates(
        &mut self,
        jurisdiction: &str,
        number: &str,
    ) -> Result<Option<CompanyRecord>, AdapterError> {
        let source = Source::OpenCorporates;
        let code = jurisdiction.replace('-', "_");
        let Some((raw, sha)) = self.ask(source, &["companies", &code, number], Vec::new()).await? else {
            return Ok(None);
        };
        let mut record = opencorporates::company(&raw).map_err(|e| unreadable(source, &e))?;
        for cited in record.officers.iter_mut().map(|o| &mut o.evidence_sha256) {
            *cited = Some(sha.clone());
        }
        for cited in record.owners.iter_mut().map(|o| &mut o.evidence_sha256) {
            *cited = Some(sha.clone());
        }
        record.evidence_sha256 = Some(sha);
        Ok(Some(record))
    }

    // ---------- a lookup ----------

    fn keep(
        &mut self,
        answer: Result<Option<CompanyRecord>, AdapterError>,
        source: Source,
    ) -> Result<bool, AdapterError> {
        match answer {
            Ok(Some(record)) => {
                self.found.insert(source);
                self.records.push(record);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => self.failed(source, e).map(|()| false),
        }
    }

    /// Opens one company at every register that can have it.
    async fn open(&mut self, mut target: Target) -> Result<(), AdapterError> {
        if self.usable(Source::Gleif) || target.gleif.is_some() {
            let answer = self.gleif(&mut target).await;
            self.keep(answer, Source::Gleif)?;
        }
        let (Some(place), Some(number)) = (&target.jurisdiction, &target.number) else { return Ok(()) };
        if place == "gb" && self.usable(Source::CompaniesHouse) {
            let answer = self.companies_house(number).await;
            if self.keep(answer, Source::CompaniesHouse)? {
                return Ok(()); // OpenCorporates' UK data is a copy of it, and its calls are few
            }
        }
        if self.usable(Source::OpenCorporates) {
            let answer = self.opencorporates(place, number).await;
            self.keep(answer, Source::OpenCorporates)?;
        }
        Ok(())
    }

    async fn search(&mut self, source: Source, name: &str) -> Result<Vec<Hit>, AdapterError> {
        let place = self.input.jurisdiction.as_deref();
        let most = self.input.max_results.to_string();
        let mut hits: Vec<Hit> = match source {
            Source::Gleif => {
                let found = self.lei_by_name(name).await?;
                found
                    .into_iter()
                    .map(|(record, data)| Hit {
                        candidate: gleif::candidate(&record),
                        target: Target { gleif: Some((record, data)), ..Target::default() },
                    })
                    .collect()
            }
            Source::CompaniesHouse | Source::OpenCorporates => {
                let uk = source == Source::CompaniesHouse;
                let (path, mut params) = if uk {
                    (["search", "companies"], pairs([("q", name.to_owned()), ("items_per_page", most)]))
                } else {
                    let order = ("order", "score".to_owned());
                    (["companies", "search"], pairs([("q", name.to_owned()), ("per_page", most), order]))
                };
                if let Some(place) = place.filter(|_| !uk) {
                    params.push(("jurisdiction_code".to_owned(), place.replace('-', "_")));
                }
                let Some((raw, sha)) = self.ask(source, &path, params).await? else { return Ok(Vec::new()) };
                let found = if uk {
                    companies_house::search(&raw)
                } else {
                    opencorporates::search(&raw).map_err(|e| unreadable(source, &e))?
                };
                let cited = |c| CompanyCandidate { evidence_sha256: Some(sha.clone()), ..c };
                found.into_iter().map(|c| Hit { candidate: cited(c), target: Target::default() }).collect()
            }
        };
        for hit in &mut hits {
            hit.target.lei.clone_from(&hit.candidate.lei);
            hit.target.jurisdiction.clone_from(&hit.candidate.jurisdiction);
            hit.target.number.clone_from(&hit.candidate.number);
        }
        if !hits.is_empty() {
            self.found.insert(source);
        }
        Ok(hits)
    }

    /// The registers' results for a name, one per company.
    async fn search_all(&mut self, name: &str) -> Result<Vec<Hit>, AdapterError> {
        let uk_only = self.input.jurisdiction.as_deref() == Some("gb");
        let mut hits: Vec<Hit> = Vec::new();
        for source in Source::ALL {
            let skip = match source {
                Source::CompaniesHouse => self.input.jurisdiction.is_some() && !uk_only,
                Source::Gleif => false,
                Source::OpenCorporates => uk_only && self.found.contains(&Source::CompaniesHouse),
            };
            if skip || !self.usable(source) {
                continue;
            }
            let found = match self.search(source, name).await {
                Ok(found) => found,
                Err(e) => {
                    self.failed(source, e)?;
                    continue;
                }
            };
            for hit in found {
                match hits.iter_mut().find(|known| same_company(&known.candidate, &hit.candidate)) {
                    Some(known) => {
                        let (kept, new) = (&mut known.candidate, hit.candidate);
                        kept.sources.extend(new.sources);
                        if kept.lei.is_none() && new.lei.is_some() {
                            (kept.lei, kept.query) = (new.lei, new.query);
                            known.target.lei.clone_from(&kept.lei);
                            known.target.gleif = hit.target.gleif;
                        }
                    }
                    None => hits.push(hit),
                }
            }
        }
        Ok(hits)
    }

    /// Opens companies of exactly this name, those in business first; gives back the rest.
    async fn by_name(&mut self, name: &str) -> Result<Vec<CompanyCandidate>, AdapterError> {
        self.ctx.progress(5.0, &format!("Searching the registers for {}", pystr::repr(name))).await?;
        let hits = self.search_all(name).await?;
        let (mut same, mut rest): (Vec<Hit>, Vec<Hit>) = hits
            .into_iter()
            .partition(|hit| names::same_name(&hit.candidate.name, name) && hit.candidate.query.is_some());
        same.sort_by_key(|hit| !hit.candidate.status.as_deref().is_some_and(|s| s.starts_with("active")));
        let most = usize::try_from(self.input.max_companies).unwrap_or(1);
        let over = same.split_off(most.min(same.len()));
        rest.splice(0..0, over);
        let count = same.len();
        for (i, hit) in same.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // a handful of companies
            let pct = 20.0 + 60.0 * i as f64 / count as f64;
            self.ctx.progress(pct, &format!("Reading {}", hit.candidate.name)).await?;
            self.open(hit.target).await?;
        }
        Ok(rest.into_iter().map(|hit| hit.candidate).collect())
    }

    fn states(&self) -> Vec<SourceState> {
        let state = |source| {
            let (status, detail) = if let Some(e) = self.failures.get(&source) {
                ("failed", Some(e.message.clone()))
            } else if self.asked.contains(&source) {
                let status = if self.found.contains(&source) { "found" } else { "nothing" };
                (status, self.cut.clone().filter(|_| source == Source::Gleif))
            } else if self.key(source).is_none() {
                let setting =
                    if source == Source::CompaniesHouse { COMPANIES_HOUSE_KEY } else { OPENCORPORATES_TOKEN };
                ("not_asked", Some(format!("no key: set {setting}")))
            } else {
                ("not_asked", None)
            };
            SourceState { source, status, detail }
        };
        Source::ALL.into_iter().map(state).collect()
    }
}

/// Whether a record is of a jurisdiction, or of a part of it (`us-de` of `us`).
fn within(record: &CompanyRecord, place: &str) -> bool {
    let rest = record.jurisdiction.as_deref().and_then(|own| own.strip_prefix(place));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn unreadable(source: Source, why: &str) -> AdapterError {
    AdapterError::parse_error(format!("{} answer: {why}", source.label()))
}

fn file_name(source: Source, path: &[&str]) -> String {
    let name = format!("{}_{}", source.label(), path.join("_"));
    let plain = |c: char| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' };
    format!("{}.json", name.chars().map(plain).take(100).collect::<String>())
}

fn same_company(a: &CompanyCandidate, b: &CompanyCandidate) -> bool {
    if let (Some(a), Some(b)) = (&a.lei, &b.lei) {
        return a == b;
    }
    match (&a.jurisdiction, &a.number, &b.jurisdiction, &b.number) {
        (Some(place), Some(number), Some(other_place), Some(other)) => {
            place == other_place
                && heimdall_ftm::numbers_are_national(place)
                && record::same_number(number, other)
        }
        _ => false,
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `1 company, 12 officers, 2 owners and 4 subsidiaries. Companies House: no key: set …`.
fn describe(lookup: &CompanyLookup, records: &[CompanyRecord]) -> String {
    let total = |of: fn(&CompanyRecord) -> usize| records.iter().map(of).sum::<usize>();
    let mut out = if lookup.companies == 0 {
        format!("No company found for {}", pystr::repr(&lookup.query))
    } else {
        format!(
            "{}: {}, {}, {}",
            count(lookup.companies, "company record", "company records"),
            count(total(|r| r.officers.len()), "officer", "officers"),
            count(total(|r| r.owners.len()), "owner", "owners"),
            count(total(|r| r.subsidiaries.len()), "subsidiary", "subsidiaries"),
        )
    };
    if lookup.candidates > 0 {
        out +=
            &format!("; {} listed, not looked up", count(lookup.candidates, "similar name", "similar names"));
    }
    for state in &lookup.sources {
        if let Some(detail) = &state.detail {
            let what = match state.status {
                "failed" => " failed:",
                "not_asked" => " not asked:",
                _ => "",
            };
            out += &format!(". {}{what} {detail}", state.source.label());
        }
    }
    out
}

#[async_trait]
impl Adapter for InvCompany {
    type Input = CompanyInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CompanyInput) -> Result<RunSummary, AdapterError> {
        let mut run = Run::new(ctx, &input);
        let candidates = match &input.lookup {
            Lookup::Name(name) => run.by_name(name).await?,
            exact => {
                let mut target = Target::default();
                match exact {
                    Lookup::Number { jurisdiction, number } => {
                        (target.jurisdiction, target.number) =
                            (Some(jurisdiction.clone()), Some(number.clone()));
                    }
                    Lookup::Lei(lei) => target.lei = Some(lei.clone()),
                    Lookup::Name(_) => {}
                }
                ctx.progress(5.0, &format!("Looking up {}", input.query)).await?;
                run.open(target).await?;
                Vec::new()
            }
        };
        let sources = run.states();
        let Run { records, evidence, captured, mut failures, .. } = run;
        // Nothing was given out yet, so a retry repeats nothing. With an answer in hand, a register that
        // failed is only named.
        if records.is_empty() && candidates.is_empty() {
            let retryable = Source::ALL.iter().find(|s| failures.get(s).is_some_and(AdapterError::retryable));
            let any = retryable.or_else(|| Source::ALL.iter().find(|s| failures.contains_key(s)));
            if let Some(error) = any.and_then(|source| failures.remove(source)) {
                return Err(error);
            }
        }
        let lookup = CompanyLookup {
            query: input.query.clone(),
            read_as: input.lookup.kind(),
            sources,
            companies: records.len(),
            candidates: candidates.len(),
        };
        emit_result(ctx, &lookup).await?;
        for record in &records {
            emit_result(ctx, record).await?;
        }
        for candidate in &candidates {
            emit_result(ctx, candidate).await?;
        }
        ctx.progress(85.0, "Adding them to the graph").await?;
        let mut graph = graph::Writer::new(ctx, &evidence);
        for record in &records {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            graph.company(record, input.include_former).await?;
        }
        Ok(RunSummary {
            message: describe(&lookup, &records),
            results: i64::try_from(records.len() + candidates.len()).unwrap_or(i64::MAX),
            evidence: captured,
            tool_version: None,
        })
    }
}
