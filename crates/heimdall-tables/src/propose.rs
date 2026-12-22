//! A first mapping from the names of the columns and what they hold, by a list of words. The operator
//! corrects it; it only has to save them typing.

use std::collections::BTreeMap;

use heimdall_ftm::props::get_schema;

use crate::mapping::{Gather, Joined, Mapping, Thing, ValueFrom};
use crate::profile::{Column, Looks};

/// What a column's name says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Meaning {
    /// Where a row about two things starts and ends: caller and called, payer and payee.
    Start,
    End,
    Date,
    Amount,
    Currency,
    Purpose,
    Role,
    CompanyName,
    /// A property of the thing the table is about.
    Prop(&'static str),
}

impl Meaning {
    pub fn is_date(self) -> bool {
        matches!(
            self,
            Self::Date
                | Self::Prop(
                    "birthDate" | "deathDate" | "incorporationDate" | "dissolutionDate" | "createdAt"
                )
        )
    }

    pub fn may_be_a_phone(self) -> bool {
        matches!(self, Self::Start | Self::End | Self::Prop("phone"))
    }
}

use Meaning::{Amount, CompanyName, Currency, Date, End, Prop, Purpose, Role, Start};

/// Names of columns in English, German, French, Spanish and Russian, in lower case and with one space
/// for anything between the words.
const WORDS: &[(Meaning, &str)] = &[
    (
        Start,
        "from|caller|caller number|calling number|a number|sender|payer|paid by|debtor|originator|source|von|anrufer|absender|zahler|auftraggeber|de|appelant|expéditeur|payeur|desde|remitente|ordenante|от кого|отправитель|плательщик|звонивший",
    ),
    (
        End,
        "to|called|callee|called number|b number|receiver|recipient|payee|beneficiary|paid to|creditor|target|destination|an|angerufener|empfänger|begünstigter|à|appelé|destinataire|bénéficiaire|para|destinatario|beneficiario|кому|получатель|абонент",
    ),
    (
        Date,
        "date|time|datetime|date time|timestamp|start time|call time|call date|payment date|transaction date|when|datum|zeit|zeitpunkt|uhrzeit|buchungstag|heure|date et heure|fecha|hora|fecha y hora|дата|время|дата и время",
    ),
    (Amount, "amount|sum|value|betrag|summe|montant|somme|importe|monto|cantidad|сумма"),
    (Currency, "currency|währung|devise|moneda|divisa|валюта"),
    (
        Purpose,
        "purpose|reference|payment reference|details|verwendungszweck|motif|libellé|concepto|назначение|назначение платежа",
    ),
    (
        Role,
        "role|relation|relationship|position|function|title|job title|rolle|funktion|beziehung|fonction|rôle|poste|cargo|función|puesto|relación|роль|должность",
    ),
    (
        CompanyName,
        "company|company name|organisation|organization|organisation name|organization name|employer|firm|business name|entity name|firma|firmenname|unternehmen|arbeitgeber|société|entreprise|raison sociale|employeur|empresa|razón social|compañía|компания|организация|работодатель",
    ),
    (
        Prop("name"),
        "name|full name|fullname|person|person name|contact|contact name|customer|customer name|client|client name|owner|director|vollständiger name|nom complet|nom et prénom|nombre completo|nombre y apellidos|фио|имя и фамилия",
    ),
    (Prop("firstName"), "first name|firstname|given name|given names|forename|vorname|prénom|nombre|имя"),
    (Prop("middleName"), "middle name|zweiter vorname|отчество"),
    (
        Prop("lastName"),
        "last name|lastname|surname|family name|nachname|familienname|nom|nom de famille|apellido|apellidos|фамилия",
    ),
    (Prop("alias"), "alias|aliases|aka|also known as|nickname|spitzname|surnom|apodo|псевдоним"),
    (
        Prop("birthDate"),
        "date of birth|birth date|birthdate|birthday|dob|born|geburtsdatum|geboren|date de naissance|né le|fecha de nacimiento|дата рождения",
    ),
    (Prop("deathDate"), "date of death|died|sterbedatum|date de décès|fecha de defunción|дата смерти"),
    (
        Prop("birthPlace"),
        "place of birth|birth place|birthplace|geburtsort|lieu de naissance|lugar de nacimiento|место рождения",
    ),
    (Prop("gender"), "gender|sex|geschlecht|sexe|sexo|género|пол"),
    (
        Prop("nationality"),
        "nationality|citizenship|staatsangehörigkeit|nationalität|nationalité|nacionalidad|гражданство|национальность",
    ),
    (Prop("country"), "country|country code|land|pays|país|страна"),
    (Prop("address"), "address|full address|street address|adresse|anschrift|dirección|domicilio|адрес"),
    (
        Prop("email"),
        "email|e mail|mail|email address|e mail address|e mail adresse|courriel|adresse e mail|correo|correo electrónico|почта|эл почта|электронная почта",
    ),
    (
        Prop("phone"),
        "phone|phone number|phone no|telephone|telephone number|mobile|mobile number|cell|cell phone|msisdn|tel|telefon|telefonnummer|handy|mobil|téléphone|numéro de téléphone|portable|teléfono|móvil|celular|телефон|номер телефона|мобильный",
    ),
    (
        Prop("website"),
        "website|web site|web|url|homepage|webseite|internetseite|site web|sitio web|página web|сайт",
    ),
    (
        Prop("username"),
        "username|user name|user|handle|login|screen name|account|benutzername|nutzername|nom d utilisateur|pseudo|usuario|логин|имя пользователя|ник",
    ),
    (
        Prop("passportNumber"),
        "passport|passport number|passport no|reisepassnummer|passnummer|numéro de passeport|pasaporte|número de pasaporte|паспорт|номер паспорта",
    ),
    (
        Prop("idNumber"),
        "id number|national id|identity number|personal id|ausweisnummer|personalausweis|numéro d identité|dni|cédula|número de identidad",
    ),
    (Prop("taxNumber"), "tax number|tax id|tin|steuernummer|numéro fiscal|nif|rfc|número fiscal"),
    (Prop("innCode"), "инн|inn"),
    (Prop("ogrnCode"), "огрн|ogrn"),
    (Prop("vatCode"), "vat|vat number|vat id|ust id|ust idnr|numéro de tva|numéro tva|iva"),
    (
        Prop("registrationNumber"),
        "registration number|reg number|reg no|registration no|company number|company no|company registration number|handelsregisternummer|hrb|siren|siret|numéro d immatriculation|número de registro|регистрационный номер",
    ),
    (
        Prop("jurisdiction"),
        "jurisdiction|country of incorporation|sitzland|juridiction|jurisdicción|юрисдикция",
    ),
    (Prop("legalForm"), "legal form|company type|rechtsform|forme juridique|forma jurídica"),
    (
        Prop("incorporationDate"),
        "incorporation date|date of incorporation|incorporated|founded|gründungsdatum|date de création|fecha de constitución|дата регистрации",
    ),
    (
        Prop("dissolutionDate"),
        "dissolution date|dissolved|auflösungsdatum|date de dissolution|fecha de disolución|дата ликвидации",
    ),
    (Prop("status"), "status|company status|statut|estado|estatus|статус"),
    (Prop("leiCode"), "lei|lei code"),
    (Prop("imoNumber"), "imo|imo number|imo no|imo nummer|numéro imo"),
    (Prop("mmsi"), "mmsi"),
    (Prop("callSign"), "call sign|callsign|rufzeichen|indicatif"),
    (Prop("flag"), "flag|flag state|flagge|pavillon|bandera|флаг"),
    (
        Prop("notes"),
        "notes|note|comment|comments|remark|remarks|bemerkung|bemerkungen|anmerkung|kommentar|remarque|remarques|commentaire|notas|observaciones|примечание|комментарий",
    ),
];

/// What a column of this name most likely holds.
pub fn meaning_of(name: &str) -> Option<Meaning> {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let whole = words.join(" ");
    let named =
        |name: &str| WORDS.iter().find(|(_, words)| words.split('|').any(|w| w == name)).map(|(m, _)| *m);
    // `Customer e-mail`, `Work phone`: what it is stands last. Too short a word says too little there.
    let last = || {
        let tail = |count: usize| words.len().checked_sub(count).map(|at| words[at..].join(" "));
        let by_tail = [tail(2), tail(1)].into_iter().flatten().filter(|tail| tail.chars().count() > 3);
        by_tail
            .filter_map(|tail| named(&tail))
            .find(|m| matches!(m, Prop("email" | "phone" | "address" | "website")))
    };
    named(&whole).or_else(last)
}

fn column(column: &Column) -> Vec<ValueFrom> {
    vec![ValueFrom::Column(column.name.clone())]
}

fn thing(key: &str, schema: &str) -> Thing {
    Thing {
        key: key.to_owned(),
        schema: schema.to_owned(),
        same_by: Vec::new(),
        props: BTreeMap::new(),
        gather: None,
    }
}

fn to(key: &str) -> Vec<ValueFrom> {
    vec![ValueFrom::Thing(key.to_owned())]
}

/// The mapping the table's columns suggest; `None` when nothing in them says what the rows are about.
pub fn propose(columns: &[Column]) -> Option<Mapping> {
    let filled: Vec<&Column> = columns.iter().filter(|column| column.filled > 0).collect();
    let find = |meaning: Meaning| filled.iter().copied().find(|column| column.meaning == Some(meaning));
    let things = match (find(Start), find(End)) {
        (Some(start), Some(end)) => between_two(start, end, &find),
        _ => about_one(&filled, &find)?,
    };
    Some(Mapping { things, ..Mapping::default() })
}

/// A list of calls, messages or payments.
fn between_two<'a>(
    start: &Column,
    end: &Column,
    find: &impl Fn(Meaning) -> Option<&'a Column>,
) -> Vec<Thing> {
    let side = |key: &str, from: &Column| {
        let mut side = thing(key, "LegalEntity");
        let prop = match from.looks {
            Looks::Phone => "phone",
            Looks::Email => "email",
            _ => "name",
        };
        side.props.insert(prop.to_owned(), column(from));
        side.same_by = vec![from.name.clone()];
        side
    };
    let mut things = vec![side("from", start), side("to", end)];
    let mut link = if let Some(amount) = find(Amount) {
        let mut link = thing("payment", "Payment");
        link.props.insert("payer".to_owned(), to("from"));
        link.props.insert("beneficiary".to_owned(), to("to"));
        link.props.insert("amount".to_owned(), column(amount));
        for (meaning, prop) in [(Date, "date"), (Currency, "currency"), (Purpose, "purpose")] {
            if let Some(found) = find(meaning) {
                link.props.insert(prop.to_owned(), column(found));
            }
        }
        link
    } else {
        let mut link = thing("contact", "UnknownLink");
        link.props.insert("subject".to_owned(), to("from"));
        link.props.insert("object".to_owned(), to("to"));
        let role =
            if start.looks == Looks::Phone && end.looks == Looks::Phone { "called" } else { "contacted" };
        link.props.insert("role".to_owned(), vec![ValueFrom::Text(role.to_owned())]);
        link.gather = Some(Gather { date: find(Date).map(|date| date.name.clone()) });
        link
    };
    link.same_by.clear();
    things.push(link);
    things
}

/// A list of people, companies, ships or accounts, perhaps with the company each person belongs to.
fn about_one<'a>(filled: &[&'a Column], find: &impl Fn(Meaning) -> Option<&'a Column>) -> Option<Vec<Thing>> {
    let has = |props: &[&'static str]| props.iter().any(|prop| find(Prop(prop)).is_some());
    let company = find(CompanyName);
    let of_a_company =
        ["registrationNumber", "leiCode", "jurisdiction", "legalForm", "incorporationDate", "vatCode"];
    let of_a_person = [
        "firstName",
        "lastName",
        "birthDate",
        "gender",
        "nationality",
        "passportNumber",
        "birthPlace",
        "idNumber",
    ];
    let person = has(&of_a_person) || (company.is_some() && has(&["name"]));
    let (key, schema) = match () {
        () if has(&["imoNumber", "mmsi"]) => ("ship", "Vessel"),
        () if person => ("person", "Person"),
        () if company.is_some() || has(&of_a_company) => ("company", "Company"),
        () if has(&["username"]) => ("account", "UserAccount"),
        () => ("entry", "LegalEntity"),
    };
    let model = get_schema(schema).ok()?;
    let mut main = thing(key, schema);
    for from in filled {
        let by_look = match from.looks {
            Looks::Email => Some("email"),
            Looks::Phone => Some("phone"),
            Looks::Url => Some("website"),
            Looks::Lei => Some("leiCode"),
            _ => None,
        };
        let named = match from.meaning {
            Some(Prop(prop)) => Some(prop),
            Some(CompanyName) if schema == "Company" => Some("name"),
            Some(Role) if schema == "Person" && company.is_none() => Some("position"),
            Some(_) => None,
            None => by_look,
        };
        // A person's row that names a company gives the company what only a company has.
        let elsewhere = |prop: &str| company.is_some() && schema == "Person" && of_a_company.contains(&prop);
        let prop = named.filter(|prop| model.get(prop).is_some_and(|p| !p.stub) && !elsewhere(prop));
        if let Some(prop) = prop {
            main.props.entry(prop.to_owned()).or_default().extend(column(from));
        }
    }
    if !main.props.contains_key("name") {
        let parts: Vec<String> = ["firstName", "middleName", "lastName"]
            .iter()
            .filter_map(|prop| find(Prop(prop)).map(|column| column.name.clone()))
            .collect();
        // A list with nothing but `Nachname` or an unknown word for a name.
        let text = filled.iter().find(|column| column.looks == Looks::Text && column.meaning.is_none());
        if !parts.is_empty() && schema == "Person" {
            let joined = Joined { columns: parts, with: " ".to_owned() };
            main.props.insert("name".to_owned(), vec![ValueFrom::Joined(joined)]);
        } else if let Some(text) = text.filter(|_| !has(&["username", "imoNumber", "mmsi"])) {
            main.props.insert("name".to_owned(), column(text));
        }
    }
    if main.props.is_empty() {
        return None;
    }
    let names = |prop: &'static str| find(Prop(prop)).map(|column| vec![column.name.clone()]);
    let told_by: &[&'static str] = match schema {
        "Person" => &["passportNumber", "idNumber", "innCode", "taxNumber"],
        "Vessel" => &["imoNumber", "mmsi"],
        "UserAccount" => &["username"],
        _ => &["leiCode", "registrationNumber", "ogrnCode", "innCode", "vatCode", "taxNumber"],
    };
    main.same_by = told_by.iter().find_map(|prop| names(prop)).unwrap_or_default();
    let mut things = vec![main];
    if let Some(company) = company.filter(|_| schema == "Person") {
        let mut firm = thing("company", "Company");
        firm.props.insert("name".to_owned(), column(company));
        for prop in of_a_company {
            if let Some(from) = find(Prop(prop)) {
                firm.props.insert(prop.to_owned(), column(from));
            }
        }
        let number = names("leiCode").or_else(|| names("registrationNumber"));
        firm.same_by = number.unwrap_or_else(|| vec![company.name.clone()]);
        let mut link = thing("link", "UnknownLink");
        link.props.insert("subject".to_owned(), to("person"));
        link.props.insert("object".to_owned(), to("company"));
        if let Some(role) = find(Role) {
            link.props.insert("role".to_owned(), column(role));
        }
        things.extend([firm, link]);
    }
    Some(things)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_a_column_is() {
        for (name, want) in [
            ("Full Name", Some(Prop("name"))),
            ("E-Mail", Some(Prop("email"))),
            ("customer e-mail", Some(Prop("email"))),
            ("Work_Phone", Some(Prop("phone"))),
            ("Geburtsdatum", Some(Prop("birthDate"))),
            ("Caller", Some(Start)),
            ("Телефон", Some(Prop("phone"))),
            ("Favourite colour", None),
            ("From here to there", None),
        ] {
            assert_eq!(meaning_of(name), want, "{name}");
        }
    }

    #[test]
    fn every_property_named_exists_and_no_word_means_two_things() {
        let types = ["Person", "Company", "Vessel", "UserAccount"].map(|name| get_schema(name).ok());
        let mut seen = std::collections::BTreeSet::new();
        for (meaning, words) in WORDS {
            if let Prop(prop) = meaning {
                assert!(types.iter().flatten().any(|schema| schema.get(prop).is_some()), "{prop}");
            }
            for word in words.split('|') {
                assert!(seen.insert(word), "{word}");
            }
        }
    }
}
